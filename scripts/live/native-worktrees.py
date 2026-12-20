"""Exercise checkout continuity only under native-guest.sh, as the enrolled user."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import importlib
import json
import os
from pathlib import Path
import pwd
import shutil
import socket
import ssl
import subprocess
import time
from urllib.parse import urlsplit

MANIFEST = """version: 1
project: moved
ports: [cache]
hooks:
  setup:
    command: 'echo started >> "$PARCELA_DATA_DIR/count" # $Id$'
services:
  web:
    command: exec /usr/bin/python -u /native-app.py
    http: {healthcheck: /}
"""
CLI = "/usr/local/bin/parcela"


def cli(*args, failure=None, no_tools=False, cwd=None):
    env = dict(os.environ, PATH="/no/tools") if no_tools else None
    result = subprocess.run([CLI, "--json", *args], capture_output=True, timeout=32, text=True, env=env, cwd=cwd)
    if failure is not None:
        assert result.returncode and failure in result.stderr, (args, result.stderr, result.stdout[:500])
        return
    assert result.returncode == 0, (args, result.stderr[:600])
    return json.loads(result.stdout)


def read_https(origin, path="/after-move"):
    url = urlsplit(origin)
    assert url.scheme == "https" and url.hostname.endswith(".localhost") and url.port == 32443
    context = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    with socket.create_connection(("127.0.0.1", url.port), timeout=4) as raw:
        with context.wrap_socket(raw, server_hostname=url.hostname) as stream:
            stream.sendall(f"GET {path} HTTP/1.1\r\nHost: {url.netloc}\r\nConnection: close\r\n\r\n".encode())
            response = http.client.HTTPResponse(stream)
            response.begin()
            return response.status, response.read()


def check_https(status):
    origin = status["endpoints"][0]["url"]
    code, body = read_https(origin)
    assert code == 200
    payload = json.loads(body)
    assert payload["url"] == origin and payload["path"] == "/after-move"
    assert payload["uid"] == os.getuid()
    return origin


def jj_target(root):
    # Reading a dirty fixture must not snapshot it and hide a regression.
    return subprocess.check_output([
        "jj", "--ignore-working-copy", "--at-op=@", "--repository", root, "--color=never",
        "--no-pager", "log", "--no-graph", "-r", "@", "-T",
        'self.commit_id() ++ " " ++ self.parents().map(|p| p.commit_id()).join(" ")',
    ], timeout=10, text=True).split()


def inspect_checkout(path, selected, sibling):
    if selected["vcs"] == "jj":
        recorded = jj_target(path)
        (path / "tracked").write_text("edited")
    fixture = importlib.import_module("native-accounts")
    fixture.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    origin, ticket = cli("ui")["launch"].split("/#login=")
    headers = {"Origin": origin, "Sec-Fetch-Site": "same-origin", "Content-Type": "application/json",
               "X-CSRF-Token": "login"}
    response, _ = fixture.request(origin, "/api/login", {"ticket": ticket}, headers=headers)
    headers["Cookie"] = response.getheader("set-cookie").split(";")[0]
    _, state = fixture.request(origin, "/api/state", headers=headers)
    headers["X-CSRF-Token"] = json.loads(state)["csrf"]
    base = f'/api/workspaces/{selected["workspace"]}/'
    revision = selected["revision"]

    def read(action):
        api = base + action
        fixture.request(origin, api, status=409, headers=headers)
        fixture.request(origin, api, {"revision": revision + 1}, status=409, headers=headers)
        fixture.request(origin, api, {"revision": revision, "path": str(path)}, status=409, headers=headers)
        _, content = fixture.request(origin, api, {"revision": revision}, headers=headers)
        assert b"my changes" not in content and b"uncommitted" not in content
        result = json.loads(content)
        assert result["workspace"] == selected["workspace"] and result["revision"] == revision
        return result

    result = read("inspect-checkout")
    assert result["vcs"] == selected["vcs"] and len(result["commit"]) == 40, result
    if result["vcs"] == "git":
        assert result["branch"] is None and result["changes"]["untracked"] >= 1, result
    else:
        assert result["jj_workspace"] == "feature" and result["changes"] is None
        assert result["commit"] == recorded[0]
    inventory = read("inspect-worktrees")
    assert not inventory["warning"] and inventory["vcs"] == selected["vcs"], inventory
    current, other = inventory["worktrees"]
    assert current["workspace"] == selected["workspace"] and current["path"] == str(path)
    assert current["active"] and current["run"] == selected["run"] and current["state"] == "registered"
    assert other["workspace"] is None and other["state"] == "unregistered" and other["path"] == str(sibling)
    if result["vcs"] == "git":
        assert current["git"]["head"] == result["commit"] and other["git"]["branch"] == "main"
    else:
        assert current["jj_commit"] == result["commit"] and other["jj_workspace"] == "default"

    def registrations(body):
        return {(w["workspace"], w["revision"]) for w in json.loads(body)["workspaces"]}

    _, refreshed = fixture.request(origin, "/api/state", headers=headers)
    assert registrations(state) == registrations(refreshed)

    def prepare(params, status=200):
        version = cli("-w", selected["workspace"], "status")["revision"]
        command = {"revision": version, "command": {"action": "worktree", "params": params}}
        _, body = fixture.request(origin, base + "prepare", command, headers=headers, status=status)
        if status == 200:
            response = json.loads(body)
            assert response["commands"] == [] and "my changes" not in str(response)
            return response["worktree"], {"approval": response["approval"]}

    def confirm(permit, destination):
        _, body = fixture.request(origin, base + "worktree", permit, headers=headers)
        fixture.request(origin, base + "worktree", permit, headers=headers, status=409)
        created = json.loads(body)
        assert created["path"] == str(destination)
        stopped = cli("-w", created["workspace"], "status")
        assert not stopped["active"] and not stopped["run"] and not stopped["endpoints"]
        assert not (Path.home() / ".local/share/parcela/resources" / (created["workspace"] + ".json")).exists()
        return created["workspace"]

    prepare({"register": str(sibling)}, 409)
    choice = {"register": other["selection"]}
    assert len(other["selection"]) == 64
    plan, permit = prepare(choice)
    assert plan["path"] == str(sibling) and not plan["create"]
    document = sibling / "parcela.yaml"
    document.write_text(MANIFEST + "# edited after approval\n")
    fixture.request(origin, base + "worktree", permit, headers=headers, status=409)
    document.write_text(MANIFEST)
    confirm(prepare(choice)[1], sibling)
    prepare(choice, 409)
    prepare({"create": "../outside"}, 409)
    prepare({"create": {"name": "signup", "revision": "@-"}}, 409)
    destination = sibling.with_name(sibling.name + "-signup")
    plan, permit = prepare({"create": "signup"})
    assert plan["create"] and plan["vcs"] == result["vcs"] and plan["name"] == "signup", plan
    assert plan["commit"] == result["commit"] and plan["path"] == plan["root"] == str(destination), plan
    assert not destination.exists()
    destination.mkdir()
    fixture.request(origin, base + "worktree", permit, headers=headers, status=409)
    assert not list(destination.iterdir())
    destination.rmdir()
    if result["vcs"] == "git":
        attrs = sibling / ".git/info/attributes"
        attrs.parent.mkdir(exist_ok=True)
        attrs.write_text("parcela.yaml text eol=crlf\n")
        confirm(prepare({"create": "signup"})[1], destination)
        assert (destination / "parcela.yaml").read_bytes() == MANIFEST.replace("\n", "\r\n").encode()
        assert not (destination / "my changes").exists()

        # Git can change a command during checkout while HEAD and the project ID stay the same.
        _, before = fixture.request(origin, "/api/state", headers=headers)
        plan, permit = prepare({"create": "changed"})
        attrs.write_text("parcela.yaml ident\n")
        _, body = fixture.request(origin, base + "worktree", permit, headers=headers, status=409)
        assert "Any created files were kept" in json.loads(body)["error"]
        assert b"echo started" not in body and b"$Id" not in body
        assert "$Id: " in (Path(plan["path"]) / "parcela.yaml").read_text()
        _, after = fixture.request(origin, "/api/state", headers=headers)
        # Consuming approval advances only the source registration.
        assert registrations(after) == {
            (workspace, version + 1 if workspace == selected["workspace"] else version)
            for workspace, version in registrations(before)
        }
        attrs.unlink()
    else:
        prepare({"create": "feature"}, 409)
        workspace = confirm(prepare({"create": "signup"})[1], destination)
        assert not (destination / ".git").exists() and (destination / ".jj").is_dir()
        assert (destination / "parcela.yaml").read_text() == MANIFEST
        assert (destination / "tracked").read_text() == "recorded"
        assert not (destination / "my changes").exists()
        child, parent = jj_target(destination)
        assert child != parent and parent == recorded[0] and jj_target(path) == recorded

        # A second, explicit review may remove only this clean, stopped sibling.
        target = f"/api/workspaces/{workspace}/"
        retirement = json.loads(fixture.request(origin, target + "retirement", headers=headers)[1])
        command = {"action": "delete_worktree", "params": {"digest": retirement["digest"]}}
        payload = {"revision": retirement["revision"], "command": command}
        if shutil.which("git"):
            review = json.loads(fixture.request(origin, target + "prepare", payload, headers=headers)[1])
            removal = review["removal"]
            assert removal["root"] == str(destination) and removal["jj_workspace"] == "signup"
            assert removal["commit"] == child and destination.is_dir()
            fixture.request(origin, target + "delete_worktree", {"approval": review["approval"]}, headers=headers)
            assert not destination.exists()
            _, after = fixture.request(origin, "/api/state", headers=headers)
            assert all(key != workspace for key, _ in registrations(after))
            assert prepare({"create": "signup"})[0]["commit"] == recorded[0]
            print("PASS dashboard creates and removes a stopped jj workspace while preserving source edits", flush=True)
        else:
            # jj can create the workspace without Git. Folder deletion needs a
            # raw object check and must refuse if its executable is unavailable.
            fixture.request(origin, target + "prepare", payload, headers=headers, status=409)
            assert destination.is_dir()
            print("PASS dashboard creates a jj workspace but keeps the folder without Git", flush=True)
        assert jj_target(path) == recorded
        assert (path / "tracked").read_text() == "edited"
        assert (path / "my changes").read_text() == "uncommitted"
    assert cli("-w", selected["workspace"], "status")["run"] == selected["run"]
    fixture.request(origin, "/api/logout", {}, headers=headers)


def exercise(path, move, sibling=None):
    first = cli("-C", path, "up")
    origin = check_https(first)
    workspace = first["workspace"]
    target = ["-w", workspace]
    selected = cli(*target, "status", cwd=sibling)
    original_stop = selected["next"].split()
    assert original_stop == ["parcela", *target, "down", "--if-run", first["run"]]
    item = Path.home() / ".local/share/parcela/resources" / f"{workspace}.json"
    record = json.loads(item.read_text())
    count = Path(record["data"]) / "count"
    assert count.read_text() == "started\n"
    (path / "my changes").write_text("uncommitted")
    if sibling:
        inspect_checkout(path, selected, sibling)
    assert read_https(origin, "/upstream-failure") == (502, b"")
    # Make the account drop a real upstream with its response still pending.
    # A withdrawn route must send 503 even if the private socket closes first.
    with ThreadPoolExecutor(max_workers=1) as worker:
        pending = worker.submit(read_https, origin, "/pending-headers")
        deadline = time.monotonic() + 3
        while not (path / "request-pending").exists():
            assert not pending.done() and time.monotonic() < deadline, "request never reached the application"
            time.sleep(.01)
        dest = move()
        assert not path.exists()
        assert cli("-w", workspace, "status", no_tools=True)["checkout_state"] == "missing"
        deadline = time.monotonic() + 6
        while True:
            try:
                status, body = read_https(origin)
                if status == 503:
                    break
                assert status == 200, (status, body[:128], path)
            except (ConnectionResetError, http.client.RemoteDisconnected):
                pass  # Withdrawal can cancel an in-flight request.
            assert time.monotonic() < deadline, "the missing checkout kept its publication"
            time.sleep(.05)
        response = pending.result()
        assert response == (503, b""), (response, path)
        deadline = time.monotonic() + 2
        while not (dest / "upstream-closed").exists():
            assert time.monotonic() < deadline, "withdrawal did not close the application socket"
            time.sleep(.01)
    cli("-w", workspace, "reconnect", dest, failure="workspace_busy")
    assert cli("-w", workspace, "down", "--if-run", first["run"], no_tools=True)["state"] == "stopped"
    assert not cli("-w", workspace, "status")["active"]
    cli("-C", dest, "up", failure="checkout_moved")
    path.mkdir(parents=True)
    (path / "parcela.yaml").write_text(MANIFEST)
    assert cli("-w", workspace, "status")["checkout_state"] == "replaced"
    cli("-C", path, "up", failure="checkout_replaced")
    alias = dest.with_name(dest.name + "-alias")
    alias.symlink_to(dest)
    cli("-w", workspace, "reconnect", alias, failure="redirected")
    assert json.loads(item.read_text()) == record
    view = cli("-C", dest, "status", "--worktrees")
    row = next(row for row in view["worktrees"] if row["path"] == str(dest))
    assert row["workspace"] == workspace and row["state"] == "moved", row
    changed = cli("-w", workspace, "reconnect", dest, no_tools=True)
    assert changed["path"] == str(dest) and changed["workspace"] == workspace
    record["source"] = str(dest)
    assert json.loads(item.read_text()) == record
    stopped = cli("-C", dest, "status")
    assert not stopped["active"] and stopped["revision"] > first["revision"]
    assert stopped["endpoints"][0]["url"] == origin and stopped["run"] == first["run"]
    assert stopped["checkout_state"] == "verified"
    start = stopped["next"].split()
    assert start == ["parcela", *target, "up"]
    second = cli(*start[1:], cwd=sibling)
    assert second["workspace"] == workspace and second["run"] != first["run"]
    assert check_https(second) == origin
    cli(*original_stop[1:], cwd=sibling, failure="run_changed")
    current = cli(*target, "status", cwd=sibling)
    assert current["ready"] and current["run"] == second["run"]
    stop = current["next"].split()
    assert stop == ["parcela", *target, "down", "--if-run", second["run"]]
    assert cli(*stop[1:], cwd=sibling)["state"] == "stopped"
    assert count.read_text() == "started\n" and (dest / "my changes").read_text() == "uncommitted"
    assert (path / "parcela.yaml").read_text() == MANIFEST
    return workspace


def checkout(tool):
    root = Path.home() / f"repo-{tool}"
    root.mkdir()
    (root / "parcela.yaml").write_text(MANIFEST)

    def vcs(*args):
        subprocess.run([tool, *args], cwd=root, timeout=10, check=True, stdout=subprocess.DEVNULL)

    if tool == "git":
        vcs("init", "--quiet", "-b", "main")

        def commit(document):
            (root / "parcela.yaml").write_text(document)
            vcs("add", "parcela.yaml")
            vcs("-c", "user.name=Alice", "-c", "user.email=alice@example.invalid", "commit", "-m", "fixture")

        # A valid working copy can mask a bad HEAD. A failed review must
        # leave the requested name free both on disk and in the repository.
        for document, error in [
            ("version: 1\n", "commit a valid parcela.yaml"),
            (MANIFEST.replace("project: moved", "project: other"), "differs from this checkout"),
        ]:
            commit(document)
            (root / "parcela.yaml").write_text(MANIFEST)
            before = subprocess.check_output(["git", "worktree", "list", "--porcelain"], cwd=root)
            cli("-C", root, "create", "feature", failure=error)
            assert subprocess.check_output(["git", "worktree", "list", "--porcelain"], cwd=root) == before
            assert not root.with_name(root.name + "-feature").exists()
        commit(MANIFEST)
    else:
        vcs("git", "init", "--colocate")
        (root / "tracked").write_text("recorded")
        vcs("describe", "-m", "fixture")
    created = cli("-C", root, "create", "feature")
    path = Path(created["path"])
    if tool == "git":
        assert path == root.with_name(root.name + "-feature")
    assert created["vcs"] == tool and not cli("-C", path, "status")["active"]
    fallback = cli("-C", root, "status", "--worktrees", no_tools=True)
    assert fallback["warning"] and any(row["workspace"] == created["workspace"] for row in fallback["worktrees"])
    moved = root.with_name(f"moved-{tool}")

    def move():
        if tool == "git":
            vcs("worktree", "move", path, moved)
        else:
            path.rename(moved)
        cli("-C", root, "create", "feature", failure="path_conflict")
        return moved

    assert exercise(path, move, root) == created["workspace"]
    if tool == "git":
        output = subprocess.check_output([CLI, "-C", root, "create", "terminal"], text=True, timeout=32)
        checkout = root.with_name(root.name + "-terminal")
        stopped = cli("-C", checkout, "status")
        assert not stopped["active"] and str(checkout) in output and stopped["workspace"] in output
        assert created["next"] in output and "parcela -w" not in output
        assert all(part in output for part in ("Review", "data bindings", "parcela up", "terminal inside", "tool directories"))


if __name__ == "__main__":
    assert pwd.getpwuid(os.getuid()).pw_name == "alice" and Path.home() == Path("/home/alice")
    assert Path(__file__) == Path("/native-worktrees.py") and "parcelavm" in Path("/proc/cmdline").read_text().split()
    os.environ.update(JJ_USER="Alice", JJ_EMAIL="alice@example.invalid", PARCELA_NO_TRUST="1")
    directory = Path.home() / "plain"
    directory.mkdir()
    (directory / "parcela.yaml").write_text(MANIFEST)
    nested = directory / "nested"
    nested.mkdir()
    (nested / ".git").mkdir()
    cli("-C", nested, "up", failure="no parcela.yaml")
    (nested / "parcela.yaml").symlink_to("missing")
    cli("-C", nested, "up", failure="expected a regular file")
    exercise(directory, lambda: directory.rename(Path.home() / "renamed directory"))
    verified = ["directory"]
    for tool in ("git", "jj"):
        if shutil.which(tool):
            checkout(tool)
            verified.append(tool)
    git = ", Git HEAD preflight and retry" if "git" in verified else ""
    print(f"PASS verified moves preserve dirty files, setup, data and HTTPS bookmarks ({', '.join(verified)}{git})")
