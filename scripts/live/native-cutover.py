"""v0.14 clean break in a no-NIC KVM guest with disposable users."""
import errno
import fcntl
import http.client
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import ssl
import subprocess

import accounts
import lifecycle

REF = Path("/opt/reference")
RETIRE = REF / "retire-v014"
PYTHON = ["/usr/bin/python3", "-I", "-S"]
INTERRUPT = """
import os, runpy, stat, sys
kind, path = sys.argv[1:3]
del sys.argv[:3]
sync = os.fsync
def interrupt(fd):
    sync(fd)
    info = os.fstat(fd)
    if kind == "anonymous":
        if stat.S_ISREG(info.st_mode) and not info.st_nlink:
            os._exit(97)
    elif stat.S_ISDIR(info.st_mode) and os.path.lexists(path) == (kind == "create"):
        os._exit(97)
os.fsync = interrupt
runpy.run_path(sys.argv[0], run_name="__main__")
"""
COLLIDE = """
import os, runpy, sys
link = os.link
def race(source, name, **kwargs):
    fd = os.open(name, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=kwargs["dst_dir_fd"])
    os.write(fd, b"PRIVATE_FIXTURE")
    os.close(fd)
    link(source, name, **kwargs)
os.link = race
sys.argv.pop(0)
runpy.run_path(sys.argv[0], run_name="__main__")
"""
USERS = ("alice", "bob")


def run(login, *args, code=0):
    proc = subprocess.run(["setpriv", "--reuid=" + login, "--regid=" + login, "--init-groups",
                           "env", "-i", "HOME=/home/" + login, "USER=" + login,
                           "PATH=/opt/incumbent:/usr/bin", "PARCELA_NO_TRUST=1",
                           "DO_NOT_TRACK=1", "PARCELA_NO_UPDATE=1", "PYTHON_COLORS=0",
                           "PARCELA_HTTPS_PORT=" + str(32530 + USERS.index(login)), *args],
                          cwd=Path("/home", login), capture_output=True, text=True, timeout=28)
    if proc.returncode != code:
        raise AssertionError((login, proc.returncode, proc.stderr[:250]))
    return proc.stdout


def checksum(path):
    return sha256(path.read_bytes()).hexdigest()


def fingerprint(path):
    info = path.lstat()
    return (info.st_ino, info.st_uid, info.st_gid, info.st_mode, info.st_ctime_ns,
            path.readlink() if path.is_symlink() else checksum(path))


def snapshot(home):
    return {p: fingerprint(p) for p in home.rglob("*") if p.is_symlink() or p.is_file()}


def certificate(path):
    return sha256(ssl.PEM_cert_to_DER_cert(path.read_text())).hexdigest()


class Account:
    def __init__(self, login):
        self.login = login
        self.home = Path("/home", login)
        self.project = self.home / "demo"
        self.binary = self.home / ".local/bin/parcela"
        self.config = self.home / ".config/parcela/config.yaml"
        self.state = self.home / ".local/state/parcela"
        self.proxy = self.state / "proxy"
        self.database = self.state / "registry.sqlite3"
        self.root = self.proxy / "data/pki/authorities/local/root.crt"
        self.port = 32530 + USERS.index(login)
        self.args = [RETIRE, "--home", self.home]
        self.resources = self.home / ".local/share/parcela/resources"
        self.lock = self.resources / "inventory.lock"

    def old(self, *args):
        return json.loads(run(self.login, REF / "parcela", "--json", "--path", self.project, *args))

    def inventory(self, blocked=False):
        raw = run(self.login, *PYTHON, *self.args, code=int(blocked))
        assert "PRIVATE_FIXTURE" not in raw
        result = json.loads(raw)
        assert bool(result["blocked"]) == blocked
        assert ("approval" in result) == bool(result["remove"] and not blocked)
        return result

    def prepare(self):
        run(self.login, "mkdir", "-p", "demo", ".local/bin", ".config/integration")
        run(self.login, "cp", REF / "parcela", self.binary)
        project = self.project / "parcela.yaml"
        project.write_text("""version: 1
project: demo
hooks:
  setup:
    command: 'id -u >> setup-count'
services:
  web:
    command: exec python -u -m http.server "$PORT" --bind 127.0.0.1
    http: {healthcheck: /}
data:
  sqlite: [app.sqlite3]
""")
        shutil.chown(project, self.login, self.login)
        run(self.login, *PYTHON, "-c", "from pathlib import Path; import os; os.umask(0o077); "
            "Path('.config/integration/key.pem').write_text('PRIVATE_FIXTURE')")
        self.old("config", "set", "badge", "false")
        preview = self.login == "alice"
        hostname = "trial-demo.localhost" if preview else "demo.localhost"
        options = ("--name", "trial", "--ttl", "1h") if preview else ()
        self.old("up", "--detach", "--no-share", "--backend-port", str(32630 + USERS.index(self.login)), *options)
        live = self.inventory(blocked=True)
        (self.workspace,) = live["workspaces"]
        route = live["workspaces"][self.workspace]
        assert route["status"] == "ready" and route["source"] == str(self.project)
        assert hostname in route["hosts"] and live["reserved_ports"]
        assert live["front_door"]["https"] == self.port
        trust = ssl.create_default_context(cafile=self.root)
        conn = http.client.HTTPConnection(hostname, self.port, timeout=5)
        try:
            conn.sock = trust.wrap_socket(socket.create_connection(("127.0.0.1", self.port), 5),
                                          server_hostname=hostname)
            conn.request("GET", "/parcela.yaml")
            response = conn.getresponse()
            assert response.status == 200 and response.read() == project.read_bytes()
        finally:
            conn.close()
        assert any("live sockets" in reason for reason in live["blocked"])
        self.old("down")
        self.data = self.state / "environments" / self.workspace / "data/app.sqlite3"
        run(self.login, *PYTHON, "-c", "import sqlite3, sys; db=sqlite3.connect(sys.argv[1]); "
            "db.execute('CREATE TABLE items(value)'); db.execute(\"INSERT INTO items VALUES('retained')\"); "
            "db.commit()", self.data)
        self.old("snapshot", "archive")
        assert (self.state / "snapshots/demo/archive/data/app.sqlite3").is_file()
        idle = self.inventory(blocked=True)
        assert any("locked" in reason for reason in idle["blocked"])
        self.old("server", "stop")
        self.setup = self.project / "setup-count"
        assert self.setup.read_text().splitlines() == [str(self.home.stat().st_uid)]
        if preview:
            spare = self.home / "spare"
            run(self.login, "mkdir", spare)
            run(self.login, "cp", project, spare)
            run(self.login, REF / "parcela", "--json", "--path", spare, "register", "--name", "spare")
        self.notices = {}
        with sqlite3.connect(f"file:{self.database}?mode=ro", uri=True) as db:
            for key, identity, project_id, source in db.execute(
                    "SELECT environment_id,identity,project_id,source FROM checkout_identities "
                    "JOIN workspaces ON workspaces.id=environment_id"):
                record = {"schema": 1, "checkout_identity": identity, "project": project_id,
                          "source": source, "data": str(self.state / "environments" / key / "data")}
                raw = (json.dumps(record, sort_keys=True) + "\n").encode()
                self.notices[self.resources / (sha256(raw).hexdigest() + ".retained")] = raw
        db.close()
        assert len(self.notices) == (2 if preview else 1)
        runtime = self.data.parent.parent
        self.marker = runtime / "setup-complete"
        assert self.marker.read_bytes() == b""
        assert ("expires_at_unix_ms" in json.loads((runtime / "owner.json").read_text())) == preview
        expected = [
            *(self.proxy / f"{item}.json" for item in ("caddy", "loaded", "owner", "router", "frontdoor",
                                                       "dashboard-socket", "injector-socket", "route-refresh")),
            *(runtime / f"{item}.json" for item in ("context", "owner", "last-successful")),
            self.config,
        ]
        if preview:
            self.mixed_records(runtime)
        else:
            owner = runtime / "owner.json"
            original = owner.read_bytes()
            owner.write_text(json.dumps({**json.loads(original), "expires_at_unix_ms": 123}))
            self.reject_record(owner)
            owner.write_bytes(original)
        unapproved = self.inventory(blocked=True)
        assert len(unapproved["blocked"]) == len(expected)
        for path in expected:
            self.args.extend(["--reviewed", path, checksum(path)])
        if preview:
            self.snapshot_without_registration()
        result = self.inventory()
        assert result["workspaces"][self.workspace]["status"] == "stopped"
        self.old_ca = certificate(self.root)
        assert result["old_ca"] == {"path": str(self.root), "sha256_der": self.old_ca}
        self.remove = [Path(item) for item in result["remove"]]
        assert self.remove[0] == self.binary and self.remove[-1] == self.database
        assert set(self.remove) == {self.binary, self.database, *expected}
        assert not self.resources.exists()
        assert sorted(result["retention"]["notices"], key=lambda n: n["path"]) == [
            {"path": str(path), "sha256": path.stem, **json.loads(self.notices[path])}
            for path in sorted(self.notices)]
        self.kept = {path: value for path, value in snapshot(self.home).items() if path not in self.remove}
        assert self.root.with_suffix(".key") in self.kept and self.data in self.kept and self.marker in self.kept
        assert self.state / "snapshots/demo/archive/data/app.sqlite3" in self.kept
        assert self.project / "parcela.yaml" in self.kept and self.home / ".config/integration/key.pem" in self.kept

    def snapshot_without_registration(self):
        # Reproduce the released CLI sequence. No cleanup in the candidate
        # is authorized to infer ownership from backup contents.
        source = self.home / "orphan"
        run(self.login, "mkdir", source)
        manifest = source / "parcela.yaml"
        manifest.write_text("version: 1\nproject: orphan\nservices:\n  web: {command: 'exit 1'}\n"
                            "data:\n  files: [saved.txt]\n")
        shutil.chown(manifest, self.login, self.login)

        def old(*args):
            run(self.login, REF / "parcela", "--json", "--path", source, *args)

        old("register")
        with sqlite3.connect(f"file:{self.database}?mode=ro", uri=True) as db:
            key, = db.execute("SELECT id FROM workspaces WHERE project_id='orphan'").fetchone()
        db.close()
        runtime = self.state / "environments" / key
        run(self.login, *PYTHON, "-c", "from pathlib import Path; import sys, os; os.umask(0o077); "
            "d=Path(sys.argv[1]); d.mkdir(parents=True, exist_ok=True); "
            "(d / 'saved.txt').write_text('keep')", runtime / "data")
        old("snapshot", "last")
        old("rm", "--data")
        assert not runtime.exists()
        project = self.state / "snapshots/orphan"
        saved = project / "last/data/saved.txt"
        assert saved.read_text() == "keep"
        before = snapshot(self.home)
        result = self.inventory(blocked=True)
        assert result["blocked"] == [f"review snapshots without a registered checkout {project}"]
        assert snapshot(self.home) == before
        # Independent owner action in this expendable guest only.
        archived = self.home / "reviewed-backup"
        run(self.login, "mv", project, archived)
        assert (archived / "last/data/saved.txt").read_text() == "keep"
        print("PASS last v0.14 checkout removal leaves snapshots and blocks retirement until owner review")

    def mixed_records(self, runtime):
        # Alter the files *before* review. Even checksums for those exact bytes
        # cannot turn evidence for another application or session into ours.
        for path, change in (
            (self.proxy / "caddy.json", lambda d: d["apps"]["http"]["servers"].update(
                other={"listen": ["127.0.0.1:32310"], "routes": []})),
            (self.proxy / "loaded.json", lambda d: d["apps"]["http"]["servers"]["https"]["routes"].append(
                {"match": [{"host": ["foreign.localhost"]}]})),
            (runtime / "context.json", lambda d: d.update(source="/home/alice/another")),
            (runtime / "context.json", lambda d: d["session"].update(environment_id="other")),
            (runtime / "owner.json", lambda d: d["session"].update(token="PRIVATE_FIXTURE")),
            (runtime / "owner.json", lambda d: d["session"].update(generation=99)),
            (runtime / "owner.json", lambda d: d.update(expires_at_unix_ms=True)),
            (runtime / "last-successful.json", lambda d: d["project"].update(id="other")),
        ):
            original = path.read_bytes()
            value = json.loads(original)
            change(value)
            path.write_text(json.dumps(value))
            self.reject_record(path)
            path.write_bytes(original)
        path = self.proxy / "devices.json"
        assert not path.exists()
        path.write_text('{"devices":[{"private_key":"PRIVATE_FIXTURE"}]}')
        path.chmod(0o600)
        shutil.chown(path, self.login, self.login)
        self.reject_record(path)
        path.unlink()
        self.marker.write_bytes(b"PRIVATE_FIXTURE")
        self.reject_record(self.marker)
        self.marker.write_bytes(b"")
        self.marker.chmod(0o644)
        self.reject_record(self.marker)
        self.marker.chmod(0o600)
        print("PASS foreign routes, credentials, session, manifest, expiry and setup marker refused at review")

    def reject_record(self, path):
        before = snapshot(self.home)
        raw = run(self.login, *PYTHON, *self.args, "--reviewed", path, checksum(path), code=1)
        # A missing consent elsewhere yields a normal blocked inventory. Require
        # a hard identity refusal for this edited record in its own right.
        assert not raw and snapshot(self.home) == before

    def refuse(self, *args):
        before = snapshot(self.home)
        run(self.login, *PYTHON, *self.args, *args, code=1)
        assert snapshot(self.home) == before

    def ambiguous(self):
        # Simulate discovery both before reset and during resumption.
        approval = self.inventory()["approval"]
        extra = self.state / "unrecognized.db"
        extra.write_bytes(b"PRIVATE_FIXTURE")
        shutil.chown(extra, self.login, self.login)
        assert any(str(extra) in reason for reason in self.inventory(blocked=True)["blocked"])
        self.refuse("--apply", approval)
        extra.unlink()

    def rejections(self):
        self.ambiguous()
        caddy = self.proxy / "caddy.json"
        original = caddy.read_bytes()
        changed = json.loads(original)
        # An edit beneath an otherwise recognized record needs an independent
        # byte review before even a brand new plan can be approved.
        changed["logging"]["logs"]["default"]["level"] = "INFO"
        caddy.write_text(json.dumps(changed))
        assert self.inventory(blocked=True)["blocked"] == [f"review exact bytes separately {caddy}"]
        changed["admin"]["listen"] = "unix//tmp/other-owner.sock"
        caddy.write_text(json.dumps(changed))
        self.refuse()
        caddy.write_bytes(original)
        self.state.chmod(0o755)
        self.refuse()
        self.state.chmod(0o700)
        run(self.login, "env", "XDG_CONFIG_HOME=/home/alice/other", *PYTHON, *self.args, code=1)
        run("bob", *PYTHON, *self.args, code=1)
        assert subprocess.run([*PYTHON, *self.args], capture_output=True).returncode == 1
        before = snapshot(self.home)
        approval = self.inventory()["approval"]
        run(self.login, *PYTHON, *self.args[:-3], "--apply", approval, code=1)
        assert snapshot(self.home) == before
        original = self.config.read_bytes()
        self.config.write_text("PRIVATE_FIXTURE")
        self.refuse("--apply", approval)
        self.config.write_bytes(original)
        approval = self.inventory()["approval"]
        with (self.proxy / "owner.lock").open() as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.refuse("--apply", approval)
        self.binary.write_text("#!/bin/sh\ntouch /home/alice/unexpected-execution\n")
        self.refuse("--apply", approval)
        self.refuse()
        assert not (self.home / "unexpected-execution").exists()
        shutil.copyfile(REF / "parcela", self.binary)
        self.refuse("--apply", approval)
        print("PASS wrong account, root, busy owner, unreviewed settings, unknown CLI and stale digest refused")

        original = self.database.read_bytes()
        with sqlite3.connect(self.database) as db:
            db.execute("CREATE TABLE retained_credential(secret)")
            db.execute("INSERT INTO retained_credential VALUES('PRIVATE_FIXTURE')")
        db.close()
        self.refuse()
        self.database.write_bytes(original)
        for link in ("symlink", "hardlink", "foreign", "corrupt"):
            path = self.proxy / "router.json"
            saved = path.read_bytes()
            path.unlink()
            if link == "symlink":
                path.symlink_to(self.data)
            elif link == "hardlink":
                os.link(self.data, path)
            else:
                path.write_bytes(saved if link == "foreign" else b'{"unknown":"PRIVATE_FIXTURE"}')
                path.chmod(0o600)
                if link == "corrupt":
                    shutil.chown(path, self.login, self.login)
            self.refuse()
            path.unlink()
            path.write_bytes(saved)
            path.chmod(0o600)
            shutil.chown(path, self.login, self.login)
        # A hardlink changes ctime, but leaves the retained content and owner intact.
        assert fingerprint(self.data)[:4] == self.kept[self.data][:4]
        assert checksum(self.data) == self.kept[self.data][-1]
        self.kept[self.data] = fingerprint(self.data)
        print("PASS mixed registry, unclassified state, symlink, hardlink, foreign owner and mixed record refused")

    def destination_rejections(self):
        original = self.database.read_bytes()
        with sqlite3.connect(self.database) as db:
            db.execute("DELETE FROM checkout_identities WHERE environment_id=?", (self.workspace,))
        db.close()
        self.refuse()
        self.database.write_bytes(original)
        share = self.resources.parent.parent
        assert not os.path.lexists(share)
        before = snapshot(self.home)
        plan = self.inventory()
        assert not os.path.lexists(share) and snapshot(self.home) == before
        share.symlink_to(self.project)
        self.refuse()
        share.unlink()
        for path in (share, self.resources.parent, self.resources):
            run(self.login, "mkdir", "-m700", path)
        share.chmod(0o777)
        self.refuse()
        share.chmod(0o755)
        self.resources.chmod(0o755)
        self.refuse()
        self.resources.chmod(0o700)
        self.refuse("--apply", plan["approval"])
        assert not self.lock.exists()
        self.lock.touch(mode=0o600)
        shutil.chown(self.lock, self.login, self.login)
        with self.lock.open() as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            assert f"locked {self.lock}" in self.inventory(blocked=True)["blocked"]
            self.refuse("--apply", plan["approval"])
        first = Path(self.inventory()["retention"]["create"][0])
        first.symlink_to(self.home / ".config/integration/key.pem")
        self.refuse()
        first.unlink()
        # Even the correct bytes at the correct path cannot be adopted under a foreign UID.
        first.write_bytes(self.notices[first])
        first.chmod(0o600)
        self.refuse()
        shutil.chown(first, self.login, self.login)
        link = self.home / "foreign"
        os.link(first, link)
        self.refuse()
        link.unlink()
        first.unlink()
        approval = self.inventory()["approval"]
        clean = snapshot(self.home)
        run(self.login, *PYTHON, "-c", COLLIDE, *self.args, "--apply", approval, code=1)
        assert first.read_bytes() == b"PRIVATE_FIXTURE"
        assert snapshot(self.home) == {**clean, first: fingerprint(first)}
        self.refuse()
        self.refuse("--apply", approval)
        first.unlink()
        self.lock.unlink()
        for path in (self.resources, self.resources.parent, share):
            path.rmdir()
        assert snapshot(self.home) == before
        print("PASS private read-only preview, identity, ancestor, lock, link, owner and publication race checks")

    def check_publication(self, path):
        info = path.lstat()
        assert info.st_uid == self.home.stat().st_uid and not path.is_symlink()
        if path.is_dir():
            assert info.st_mode & 0o777 == 0o700
        else:
            assert info.st_mode & 0o777 == 0o600 and info.st_nlink == 1
            assert path.read_bytes() == (b"" if path == self.lock else self.notices[path])
            self.kept[path] = fingerprint(path)

    def retire(self, interrupted):
        pending = self.remove.copy()
        original = {path: fingerprint(path) for path in pending}
        before = snapshot(self.home)
        create = [Path(path) for path in self.inventory()["retention"]["create"]]
        assert before == snapshot(self.home)
        publications = len(create)
        while pending:
            plan = self.inventory()
            assert [Path(item) for item in plan["remove"]] == pending
            assert [Path(item) for item in plan["retention"]["create"]] == create
            args = [*self.args, "--apply", plan["approval"]]
            if interrupted:
                if create:
                    target = create.pop(0)
                    if target in self.notices:
                        before = snapshot(self.home)
                        run(self.login, *PYTHON, "-c", INTERRUPT, "anonymous", target, *args, code=97)
                        assert not target.exists() and snapshot(self.home) == before
                        assert self.inventory() == plan
                    run(self.login, *PYTHON, "-c", INTERRUPT, "create", target, *args, code=97)
                    self.check_publication(target)
                else:
                    assert all(path in self.kept for path in self.notices)
                    target = pending.pop(0)
                    run(self.login, *PYTHON, "-c", INTERRUPT, "remove", target, *args, code=97)
                    assert not target.exists()
                self.refuse("--apply", plan["approval"])
                if len(pending) == len(self.remove) - 1:
                    self.ambiguous()
            else:
                assert json.loads(run(self.login, *PYTHON, *args))["removed"] == plan["remove"]
                for path in create:
                    self.check_publication(path)
                pending.clear()
            assert snapshot(self.home) == {**self.kept, **{p: original[p] for p in pending}}
        assert self.inventory()["remove"] == []
        assert all(path in self.kept for path in self.notices)
        if interrupted:
            print(f"PASS {publications} durable publication steps and {len(self.notices)} anonymous writes interrupted")
        self.verify()

    def original_checkout(self):
        def cli(command, success=True):
            return json.loads(accounts.run(self.login, "parcela", "--json", "-C", self.project,
                                            command, success=success))

        denied = cli("up", success=False)
        assert "retained_data" in denied["error"], denied
        state = cli("status")
        assert not state["active"] and state["workspace"] != self.workspace
        self.verify()
        origin, headers = accounts.dashboard(self.login)
        path = "/api/workspaces/" + state["workspace"]

        def inspect():
            return json.loads(accounts.request(origin, path + "/plan", headers=headers)[1])

        plan = inspect()
        matches = plan["data"]["retained"]
        assert plan["data"]["resource"] is None
        assert matches == [
            {"external": True, "id": path.stem, **{k: json.loads(self.notices[path])[k]
                                                   for k in ("source", "project", "data")}}
            for path in sorted(self.notices)]
        review = plan["data"]["retention_review"]
        assert len(review) == 64

        def choose(review, status):
            proposal = {"revision": inspect()["revision"], "command": {
                "action": "fresh", "params": {"digest": plan["digest"], "review": review}}}
            reply = accounts.request(origin, path + "/prepare", proposal, headers=headers)[1]
            accounts.request(origin, path + "/fresh", {"approval": json.loads(reply)["approval"]},
                             headers=headers, status=status)

        choose(review[:-1], 409)
        assert inspect()["data"]["resource"] is None
        self.verify()
        choose(review, 200)
        after = inspect()["data"]
        data = Path(after["resource"]["data"])
        assert data != self.data.parent and list(data.iterdir()) == []
        assert after["retained"] == matches and not after["retention_review"]
        assert not cli("status")["active"]
        self.verify()

        # The earlier review cannot cover storage discovered before setup.
        example = json.loads(next(iter(self.notices.values())))
        example["data"] = str(self.home / "offline-store")
        raw = json.dumps(example, sort_keys=True)
        notice = self.resources / (sha256(raw.encode()).hexdigest() + ".retained")
        run(self.login, *PYTHON, "-c", "import os, sys; from pathlib import Path; "
            "os.umask(0o077); Path(sys.argv[1]).write_text(sys.argv[2])", notice, raw)
        self.kept[notice] = fingerprint(notice)
        directory = data.stat().st_ino
        denied = cli("up", success=False)
        assert "retained_data" in denied["error"], denied
        choose(review, 409)
        changed = inspect()["data"]
        assert len(changed["retained"]) == len(matches) + 1
        assert changed["resource"] == after["resource"]
        choose(changed["retention_review"], 200)
        assert not inspect()["data"]["retention_review"]
        assert data.stat().st_ino == directory and list(data.iterdir()) == []
        assert not cli("status")["active"]
        self.verify()

    def verify(self):
        with socket.socket() as probe:
            probe.settimeout(2)
            assert probe.connect_ex(("127.0.0.1", self.port)) == errno.ECONNREFUSED
        assert all(fingerprint(p) == value for p, value in self.kept.items())
        assert not any(path.exists() for path in self.remove)
        with sqlite3.connect(f"file:{self.data}?mode=ro", uri=True) as db:
            assert db.execute("SELECT value FROM items").fetchall() == [("retained",)]
        db.close()


def jobs(account):
    approval = account.inventory()["approval"]
    job = account.home / ".config/systemd/user/parcela-autostart.service"
    run(account.login, "mkdir", "-p", job.parent)
    job.write_text("[Service]\nExecStart=/usr/bin/touch /home/alice/unexpected-job\n")
    shutil.chown(job, account.login, account.login)
    link = job.parent / "default.target.wants" / job.name
    run(account.login, "mkdir", "-p", link.parent)
    run(account.login, "ln", "-s", job, link)
    stale = lifecycle.UNITS / "parcela-http.socket"
    assert not os.path.lexists(stale)
    stale.write_text("[Socket]\nListenStream=127.0.0.1:32449\n")
    before = {p: fingerprint(p) for p in [job, link, stale]}
    assert set(account.inventory(blocked=True)["jobs"]) == {str(p) for p in before}
    account.refuse("--apply", approval)
    lifecycle.refused(lifecycle.INITIAL, "legacy job parcela-http.socket")
    for path, value in before.items():
        assert fingerprint(path) == value
        path.unlink()
    assert not (account.home / "unexpected-job").exists()
    print("PASS stale relay, user activation link and untrusted job found and preserved")


def fresh(accounts_before):
    args = (*lifecycle.ENROLL, "--port", str(accounts.PORT))
    with lifecycle.listener("127.0.0.1", accounts.PORT):
        lifecycle.refused(args, "TCP 127.0.0.1:32443")
    assert lifecycle.admin(*args, "--plan")["changed"] and not lifecycle.ROOT.exists()
    assert lifecycle.admin(*args)["changed"] and not lifecycle.admin(*args)["changed"]
    accounts.TRUST = ssl.create_default_context(cafile=lifecycle.ROOT)
    assert all(certificate(lifecycle.ROOT) != a.old_ca for a in accounts_before)
    print("PASS occupied port preserved, fresh two-account install and distinct issuer confirmed")
    started = {}
    for account in accounts_before:
        login = account.login
        project = accounts.home(login)
        accounts.run(login, "mkdir", project)
        manifest = project / "parcela.yaml"
        manifest.write_text(accounts.MANIFEST)
        shutil.chown(manifest, login, login)
        result = accounts.cli(login, "up")
        assert result["workspace"] != account.workspace
        accounts.check_app(login, result, ipv6=login == "bob")
        started[login] = result
    assert started["alice"]["endpoints"][0]["url"] != started["bob"]["endpoints"][0]["url"]
    for account in accounts_before:
        accounts.cli(account.login, "down", "--if-run", started[account.login]["run"])
        account.verify()
    print("PASS fresh private HTTPS apps, distinct URLs, retained old data and old ports closed")
    for account in accounts_before:
        account.original_checkout()
    print("PASS retained_data before setup, exact account dashboard notices and explicit empty data decision")
    print("PASS both accounts reject stale approvals after reservation and preserve the directory on review")
    browser_test = Path("/suite/check-retention-installed.mjs")
    if browser_test.is_file():
        for account, browser in zip(accounts_before, ("Chromium", "Brave"), strict=True):
            version = accounts.run(account.login, "node", browser_test, browser).strip()
            account.verify()
            print(f"PASS F {browser} {version} rejected stale confirmations, reserved empty data "
                  "and kept workspace files before explicit setup")


def exercise():
    alice, bob = [Account(login) for login in USERS]
    with lifecycle.incumbent():
        for account in (alice, bob):
            account.prepare()
        print("PASS two v0.14 applications, setup hooks, timed preview, verified TLS, locks and CA fingerprints")
        jobs(alice)
        alice.rejections()
        alice.destination_rejections()
        before = snapshot(bob.home)
        alice.retire(interrupted=True)
        assert snapshot(bob.home) == before
        print(f"PASS all {len(alice.remove)} post-fsync interruptions, stale replays and second-root isolation")
        bob.retire(interrupted=False)
        print("PASS one-shot retirement and repeated empty plans preserve keys, SQLite, snapshots and source")
        fresh((alice, bob))


if __name__ == "__main__":
    if (not __debug__ or os.geteuid() or Path(__file__) != Path("/suite.py")
            or "parcelavm" not in Path("/proc/cmdline").read_text().split()
            or os.listdir("/sys/class/net") != ["lo"]):
        raise SystemExit(2)
    exercise()
