"""Exercise per-workspace inputs only in the no-network systemd test guest."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib
import json
import os
from pathlib import Path
import pwd
import ssl
from uuid import uuid4

fixture = importlib.import_module("native-accounts")
SECRET = uuid4().hex
MARKER = "SHELL_A_ONLY"


def project(login, private):
    user = pwd.getpwnam(login)
    directory = fixture.home(login)
    directory.mkdir(mode=0o700)
    file = directory / "parcela.yaml"
    manifest = fixture.MANIFEST.replace("project: sample", "project: " + fixture.CHECKOUT)
    if private:
        manifest += """env:
  COPY: '${PRIVATE_INPUT}'
  OMIT_ME: project
"""
        manifest = manifest.replace("  web:\n", "  web:\n    env: {OMIT_ME: service}\n")
        manifest = manifest.replace("exec /usr/bin/sleep 900", "exec checkout-worker")
        tools = directory / "tools"
        tools.mkdir(mode=0o700)
        worker = tools / "checkout-worker"
        worker.write_text("#!/bin/sh\nexec /usr/bin/sleep 900\n")
        worker.chmod(0o700)
        for path in (tools, worker):
            os.chown(path, user.pw_uid, user.pw_gid)
    file.write_text(manifest)
    for path in (directory, file):
        os.chown(path, user.pw_uid, user.pw_gid)
    return directory


def write(login, path, value):
    user = pwd.getpwnam(login)
    toolpath = str(fixture.home(login) / "tools") + ":/usr/bin"
    content = json.dumps({"PRIVATE_INPUT": value, "OMIT_ME": None, "PATH": toolpath})
    path.write_text(content)
    path.chmod(0o600)
    os.chown(path, user.pw_uid, user.pw_gid)


def environment(pid):
    fields = Path("/proc", str(pid), "environ").read_bytes().decode().split("\0")
    return dict(field.split("=", 1) for field in fields if field)


def exercise(login):
    directory = project(login, True)
    file = Path(fixture.cli(login, "init", "--inputs")["environment_file"])
    assert not file.exists() and file.name == "environment.json"
    assert (file.parent.stat().st_mode & 0o777) == 0o700
    assert not (directory / "setup-count").exists()
    missing = fixture.cli(login, "up", success=False)["error"]
    assert "unresolved placeholder" in missing and str(file) in missing
    workspace = fixture.cli(login, "status")
    assert not workspace["active"] and workspace["environment_file"] == str(file)
    assert MARKER not in environment(workspace["agent_pid"])
    write(login, file, SECRET)
    file.chmod(0o640)
    assert "private file" in fixture.cli(login, "up", success=False)["error"]
    file.chmod(0o600)
    fixture.run("bob" if login == "alice" else "alice", "test", "-r", str(file), success=False)
    assert not (directory / "setup-count").exists()
    origin, headers = fixture.dashboard(login)
    root = "/api/workspaces/" + workspace["workspace"]

    def api(suffix, data=None, status=200):
        _, body = fixture.request(origin, root + suffix, data, headers=headers, status=status)
        assert SECRET.encode() not in body
        assert hashlib.sha256(file.read_bytes()).hexdigest().encode() not in body
        return json.loads(body)

    def prepare():
        command = {"action": "up", "params": {"digest": api("/plan")["digest"]}}
        review = api("/prepare", {"command": command, "revision": fixture.cli(login, "status")["revision"]})
        assert review["environment"] == {"set": ["PATH", "PRIVATE_INPUT"], "unset": ["OMIT_ME"]}
        return {"approval": review["approval"]}

    old = prepare()
    value = SECRET + login + "-${PORT}"
    write(login, file, value)
    api("/up", old, 409)
    assert not fixture.cli(login, "status")["active"] and not (directory / "setup-count").exists()
    api("/up", prepare())
    live = fixture.cli(login, "status", "--wait")
    app = fixture.check_app(login, live)
    env = environment(app)
    assert env["COPY"] == value == env["PRIVATE_INPUT"]
    assert "OMIT_ME" not in env and MARKER not in env and "SSH_AUTH_SOCK" not in env
    assert env["PATH"] == str(directory / "tools") + ":/usr/bin"
    assert MARKER not in environment(live["owner_pid"])
    _, state = fixture.request(origin, "/api/state", headers=headers)
    for body in [state, json.dumps(live).encode(), json.dumps(fixture.cli(login, "logs")).encode(),
                 (file.parent / "run.json").read_bytes(), (file.parent / "owner.json").read_bytes()]:
        assert SECRET.encode() not in body
    # A changed input cannot authorize a restart or disable a stop.
    command = {"action": "restart", "params": {"run": live["run"], "service": "web"}}
    write(login, file, SECRET + "-changed")
    api("/prepare", {"command": command, "revision": live["revision"]}, 409)
    assert fixture.check_app(login, fixture.cli(login, "status")) == app
    file.unlink()
    directory.rename(directory.with_suffix(".moved"))
    by_id = ("-w", live["workspace"])
    assert fixture.cli(login, *by_id, "status")["run"] == live["run"]
    assert fixture.cli(login, *by_id, "down", "--if-run", live["run"])["state"] == "stopped"
    print("PASS private tool path, literal input, explicit unset, changed approvals and stop by ID for", login)


def start_here(login, directory, search, *args):
    return json.loads(fixture.run(
        login, "/usr/bin/env", "-C", str(directory), "PATH=" + search, "LANG=C",
        "/usr/local/bin/parcela", "--json", *args, "up"))


def terminal_tools(login):
    user = pwd.getpwnam(login)
    fixture.CHECKOUT = "tool-test"
    directory = project(login, False)
    tools = directory.parent / "my-tools"
    tools.mkdir(mode=0o700)
    helper = tools / "my-runtime"
    helper.write_text("#!/bin/sh\nprintf '%s\\n' \"$0\" >> starts\nexec /usr/bin/sleep 900\n")
    helper.chmod(0o700)
    for path in (tools, helper):
        os.chown(path, user.pw_uid, user.pw_gid)
    file = directory / "parcela.yaml"
    file.write_text(file.read_text().replace("exec /usr/bin/sleep 900", "exec my-runtime"))
    sub = directory / "sub"
    sub.mkdir(mode=0o755)
    expected = str(tools) + ":/usr/bin"
    context = ".::/missing:/tmp:" + expected + ":" + str(tools)
    live = start_here(login, sub, context)
    saved = Path(live["environment_file"]).with_name("tool-path.json")
    data = saved.read_bytes()
    assert (saved.stat().st_mode & 0o777) == 0o600
    assert SECRET.encode() not in data and str(tools).encode() in data
    fixture.run("bob" if login == "alice" else "alice", "test", "-r", str(saved), success=False)

    def check(started, count):
        app = environment(fixture.check_app(login, started))
        assert app["PATH"] == expected and app["HOME"] != user.pw_dir
        assert app["LANG"] == "C.UTF-8"
        assert not {MARKER, "SSH_AUTH_SOCK", "PRIVATE_INPUT"} & app.keys()
        assert str(tools) not in environment(started["owner_pid"]).get("PATH", "")
        assert str(tools) not in environment(started["agent_pid"]).get("PATH", "")
        assert str(tools) not in json.dumps(started)
        assert str(tools) not in saved.with_name("run.json").read_text()
        assert fixture.poll(lambda: (directory / "starts").read_text().splitlines() == [str(helper)] * count)

    check(live, 1)
    assert start_here(login, sub, "/usr/bin")["run"] == live["run"]
    assert saved.read_bytes() == data
    fixture.cli(login, "down", "--if-run", live["run"])

    # A terminal in a different project must not select this project's runtime.
    fixture.CHECKOUT = "neighbor"
    other = project(login, False)
    neighbor = start_here(login, sub, context, "-C", str(other))
    assert str(tools) not in environment(fixture.check_app(login, neighbor))["PATH"]
    fixture.cli(login, "down", "--if-run", neighbor["run"])
    fixture.CHECKOUT = "tool-test"
    again = start_here(login, other, "/usr/bin", "-w", live["workspace"])
    check(again, 2)
    fixture.cli(login, "down", "--if-run", again["run"])

    origin, headers = fixture.dashboard(login)
    endpoint = "/api/workspaces/" + live["workspace"]
    def api(action, params=None, status=200):
        _, response = fixture.request(origin, endpoint + action, params, headers=headers, status=status)
        assert str(tools).encode() not in response
        return json.loads(response)
    def confirm():
        command = {"action": "up", "params": {"digest": api("/plan")["digest"]}}
        review = api("/prepare", {"command": command, "revision": fixture.cli(login, "status")["revision"]})
        assert review["environment"] == {"set": [], "unset": [], "terminal_path": True}
        return {"approval": review["approval"]}

    approval = confirm()
    saved.write_bytes(data.replace(expected.encode(), b"/usr/bin"))
    api("/up", approval, 409)
    assert not fixture.cli(login, "status")["active"]
    saved.write_bytes(data)
    api("/up", confirm())
    restarted = fixture.cli(login, "status", "--wait")
    check(restarted, 3)
    # Removing the tool tree cannot block an ordinary verified stop.
    tools.rename(tools.with_suffix(".moved"))
    assert fixture.cli(login, "down", "--if-run", restarted["run"])["state"] == "stopped"
    assert "tool_path_unavailable" in fixture.cli(login, "up", success=False)["error"]
    assert saved.read_bytes() == data
    if login == "alice":
        tools.with_suffix(".moved").rename(tools)
        delayed_launch(login, directory, expected, saved, data)
    print("PASS checkout-local tool lookup, browser reuse, shell isolation and stop after removal for", login)


def delayed_launch(login, directory, expected, saved, data):
    manifest = directory / "parcela.yaml"
    contents = manifest.read_text()
    pause = "  prestart:\n    command: 'touch paused; while ! test -e resume; do sleep 0.1; done'\n"
    manifest.write_text(contents.replace("services:\n", pause + "services:\n"))
    before = (directory / "starts").read_bytes()
    with ThreadPoolExecutor(max_workers=1) as pool:
        pending = pool.submit(fixture.cli, login, "up", success=False)
        fixture.poll(lambda: (directory / "paused").exists())
        saved.write_bytes(data.replace(expected.encode(), b"/usr/bin"))
        (directory / "resume").touch()
        result = pending.result()
    assert "environment_changed" in result["error"], result
    assert (directory / "starts").read_bytes() == before
    saved.write_bytes(data)
    fixture.poll(lambda: not fixture.cli(login, "status")["active"])

    # A declared stop cannot run through a different PATH. Recover just
    # this lease once the original tool directory returns.
    manifest.write_text(contents + "    stop: 'echo cleaned >> stops'\n")
    live = fixture.cli(login, "up")
    tools = Path(expected.split(":")[0])
    tools.rename(tools.with_suffix(".moved"))
    stop = ("down", "--if-run", live["run"])
    fixture.cli(login, *stop, success=False)
    assert not (directory / "stops").exists()
    assert fixture.cli(login, "status")["run"] == live["run"]
    tools.with_suffix(".moved").rename(tools)
    assert fixture.cli(login, *stop)["state"] == "stopped"
    assert (directory / "stops").read_text().splitlines() == ["cleaned"]
    print("PASS a changed tool list blocks delayed services and custom stop waits for its original context")


if __name__ == "__main__":
    if (not __debug__ or os.geteuid() or Path(__file__) != Path("/native-inputs.py")
            or "parcelavm" not in Path("/proc/cmdline").read_text().split()):
        raise SystemExit(2)
    fixture.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    fixture.CHECKOUT = "input-test"
    os.environ.update(SHELL_A_ONLY=SECRET, SSH_AUTH_SOCK="/run/no-credentials-here")
    for user in fixture.USERS:
        exercise(user)
    fixture.CHECKOUT = "other-checkout"
    project("alice", False)
    second = fixture.cli("alice", "up")
    env = environment(fixture.check_app("alice", second))
    assert not {"PRIVATE_INPUT", "COPY", MARKER, "SSH_AUTH_SOCK"} & env.keys()
    assert "input-test" not in env["PATH"]
    fixture.cli("alice", "down", "--if-run", second["run"])
    print("PASS a second checkout starts with no inherited secrets")
    for user in fixture.USERS:
        terminal_tools(user)
