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
import os, runpy, sys
sync = os.fsync
def interrupt(fd):
    sync(fd)
    os._exit(97)
os.fsync = interrupt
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
    command: 'true'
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
        result = self.inventory()
        assert result["workspaces"][self.workspace]["status"] == "stopped"
        self.old_ca = certificate(self.root)
        assert result["old_ca"] == {"path": str(self.root), "sha256_der": self.old_ca}
        self.remove = [Path(item) for item in result["remove"]]
        assert self.remove[0] == self.binary and self.remove[-1] == self.database
        assert set(self.remove) == {self.binary, self.database, *expected}
        self.kept = {path: value for path, value in snapshot(self.home).items() if path not in self.remove}
        assert self.root.with_suffix(".key") in self.kept and self.data in self.kept and self.marker in self.kept
        assert self.state / "snapshots/demo/archive/data/app.sqlite3" in self.kept
        assert self.project / "parcela.yaml" in self.kept and self.home / ".config/integration/key.pem" in self.kept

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

    def retire(self, interrupted):
        pending = self.remove.copy()
        original = {path: fingerprint(path) for path in pending}
        while pending:
            plan = self.inventory()
            assert [Path(item) for item in plan["remove"]] == pending
            args = [*self.args, "--apply", plan["approval"]]
            if interrupted:
                run(self.login, *PYTHON, "-c", INTERRUPT, *args, code=97)
                assert not pending.pop(0).exists()
                self.refuse("--apply", plan["approval"])
                if len(pending) == len(self.remove) - 1:
                    self.ambiguous()
            else:
                assert json.loads(run(self.login, *PYTHON, *args))["removed"] == plan["remove"]
                pending.clear()
            assert snapshot(self.home) == {**self.kept, **{p: original[p] for p in pending}}
        assert self.inventory()["remove"] == []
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


def exercise():
    alice, bob = [Account(login) for login in USERS]
    with lifecycle.incumbent():
        for account in (alice, bob):
            account.prepare()
        print("PASS two v0.14 applications, setup hooks, timed preview, verified TLS, locks and CA fingerprints")
        jobs(alice)
        alice.rejections()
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
