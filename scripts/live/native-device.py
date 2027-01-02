"""Booted by check-native-device-vm with a synthetic transport. Never a real key."""
import hashlib
import json
import os
from pathlib import Path
import pwd
import pty
import re
import select
import secrets
import shutil
import socket
import ssl
import subprocess
import time

from accounts import MANIFEST, cli, home, poll, run

STAGE = "/opt/parcela/staging/parcela"
CURRENT = "/opt/parcela/bin/parcela"
ZONE = Path("/run/parcela-vm-embedded")
SAVED = Path("/disk/private-fixture")
APPROVED = Path("/etc/private-policy.json")
ROOT = Path("/device-root.crt")
PEERS = ["alice", "bob"]


def operator(*args, binary=CURRENT, file=None, success=True):
    proc = subprocess.run([binary, "--json", "install", *args], stdin=file or subprocess.DEVNULL,
                          capture_output=True, text=True, timeout=60)
    assert (proc.returncode == 0) == success, (args, proc.returncode)
    if success:
        return json.loads(proc.stdout)


def provision(tailnet=None, binary=CURRENT, success=True):
    doc = {"schema": 1, "local": {"port": 32443, "https_443": True}, "accounts": [
        {"login": login, "headless": True} for login in PEERS]}
    if tailnet is not None:
        doc["tailnet"] = tailnet
    APPROVED.write_text(json.dumps(doc))
    APPROVED.chmod(0o600)
    return operator("--policy", APPROVED, binary=binary, success=success)


def edge_file(path):
    os.chown(path, 0, pwd.getpwnam("parcela-edge").pw_gid)
    path.chmod(0o750 if path.is_dir() else 0o640)


def certificate(host, name):
    request = Path("/root/leaf.csr")
    ext = Path("/root/extensions")
    ext.write_text("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
                   "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:" + host + "\n")
    key, chain = (ZONE / (name + ext) for ext in (".key", ".crt"))
    subprocess.run(["openssl", "req", "-new", "-newkey", "ec", "-nodes", "-pkeyopt",
                    "ec_paramgen_curve:prime256v1", "-subj", "/CN=" + host, "-keyout",
                    key, "-out", request], check=True)
    subprocess.run(["openssl", "x509", "-req", "-in", request, "-CA", ROOT,
                    "-CAkey", "/root/device-root.key", "-set_serial", str(secrets.randbits(120)),
                    "-days", "1", "-extfile", ext, "-out", chain], check=True)
    for path in (chain, key):
        edge_file(path)


def enroll():
    ZONE.mkdir(mode=0o700)
    edge_file(ZONE)
    secret = ("tskey-auth-VMONLY" + secrets.token_hex(16)).encode("ascii")
    digest = ZONE / "auth.sha256"
    digest.write_text(hashlib.sha256(secret).hexdigest())
    edge_file(digest)
    opts = ("--enroll-tailnet",)
    with open("/run/one-use", "w+b") as file:
        file.write(secret + b"\n")
        file.seek(0)
        os.fchmod(file.fileno(), 0o644)
        operator(*opts, file=file, success=False)
        assert file.tell() == 0
        os.fchmod(file.fileno(), 0o600)
        assert operator(*opts, "--plan", file=file)["plan"] and file.tell() == 0
        receipt = operator(*opts, file=file)
    Path("/run/one-use").unlink()
    digest.unlink()
    assert receipt["changed"] and receipt["device"] == {
        "node": "vm-device", "tailnet": "vm-tailnet",
        "ips": ["100.64.77.1"], "fqdn": receipt["name"] + ".tail-test.ts.net"}
    assert secret not in Path("/var/lib/parcela/installation.json").read_bytes()
    assert operator(*opts)["device"] == receipt["device"]
    run("alice", "cat", "/var/lib/parcela/edge/tsnet/parcela-device.json", success=False)
    print("PASS protected enrollment input, unchanged plan, repeatable receipt and private state")
    return {k: receipt[k] for k in ("name", "device")}


def diagnosis(login):
    return json.loads(run(login, "parcela", "--json", "doctor"))


def wait_ready(login, host):
    deadline = time.monotonic() + 32
    while True:
        report = diagnosis(login)
        remote = report.get("remote_dashboard") or {}
        if report["ready"] and remote.get("url") == "https://" + host + "/":
            assert remote["ready"] and report["capabilities"]["remote_dashboard"]
            break
        assert time.monotonic() < deadline, (login, report["reason"], remote, report["agent"])
        time.sleep(0.25)


def leaf(host, peer=1):
    ctx = ssl.create_default_context(cafile=ROOT)
    ctx.set_alpn_protocols(["http/1.1"])
    with socket.create_connection(("127.0.0.1", 36440 + peer), 4) as raw:
        with ctx.wrap_socket(raw, server_hostname=host) as conn:
            assert conn.getpeercert()["subjectAltName"] == (("DNS", host),)
            return conn.getpeercert(binary_form=True)


def marker(name):
    path = ZONE / name
    path.touch()
    edge_file(path)
    return path


def prepare():
    for login in PEERS:
        project = home(login)
        project.mkdir(mode=0o700)
        (project / "parcela.yaml").write_text(MANIFEST)
        for entry in (project, project / "parcela.yaml"):
            shutil.chown(entry, login, login)
    provision(binary=STAGE)
    assert all("remote_dashboard" not in diagnosis(login) for login in PEERS)
    policy = enroll()
    host = policy["device"]["fqdn"]
    # Enrollment alone must not expose the private device or open a menu.
    with Terminal("alice", menu=True) as terminal:
        local = terminal.read("no private dashboard configured")
        assert ".localhost" in local and "#login=" in local and host not in local
        assert "Pair a browser" not in local and terminal.proc.wait(timeout=6) == 0
    certificate(host, "device")
    certificate(host, "device-next")
    policy.update(names="services", dashboard=PEERS)
    provision(policy, success=False)
    policy["acknowledge_public_ct"] = True
    provision(policy)
    for login in PEERS:
        wait_ready(login, host)
    one = leaf(host)
    marker("renew")
    poll(lambda: leaf(host) != one)
    print("PASS two enrolled boot agents, protected device HTTPS, CT opt-in and synthetic leaf renewal")
    return host


class Browser:
    def __init__(self, login, host, peer, app="", slot=0, *, saved=False):
        self.login = login
        self.peer = peer
        binary = "/opt/brave-bin/brave" if login == "alice" else "/usr/lib/chromium/chromium"
        self.proc = subprocess.Popen(
            ["setpriv", "--reuid=observer", "--regid=observer", "--init-groups",
             "env", "-i", "HOME=/home/observer", "USER=observer", "PATH=/usr/bin",
             "PARCELA_CHROMIUM_EXECUTABLE=" + binary, "node",
             "/suite/check-device-installed.mjs", host, str(peer), login, app, str(slot),
             "saved" if saved else "temporary"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd="/home/observer", text=True)

    def step(self, op, invitation=None):
        if invitation is not None:
            encoded = json.dumps(invitation, separators=(",", ":"))
        else:
            encoded = ""
        print(f"{op} {encoded}".rstrip(), file=self.proc.stdin, flush=True)
        assert select.select([self.proc.stdout], [], [], 24)[0], ("browser hung", self.login, op)
        data = self.proc.stdout.readline()
        assert data, ("browser exited", self.login, op)
        response = json.loads(data)
        if op == "pair":
            return response
        assert response == "ok"

    def __enter__(self):
        return self

    def __exit__(self, *error):
        self.proc.stdin.close()
        status = self.proc.wait(timeout=12)
        assert error[0] or not status


class Terminal:
    def __init__(self, login, *, menu=False, redirect=None):
        self.fd, slave = pty.openpty()
        self.proc = subprocess.Popen(
            ["setpriv", "--reuid=" + login, "--regid=" + login, "--init-groups",
             "env", "HOME=/home/" + login, "USER=" + login, "PARCELA_NO_TRUST=1",
             "SSH_TTY=/dev/pts/0", "parcela", "ui", *([] if menu else ["--pair"])],
            stdin=subprocess.DEVNULL if redirect == "stdin" else slave,
            stdout=subprocess.PIPE if redirect == "stdout" else slave,
            stderr=subprocess.DEVNULL if redirect == "stderr" else slave, cwd=home(login))
        os.close(slave)

    def read(self, message):
        buf = b""
        while message.encode() not in buf:
            assert select.select([self.fd], [], [], 15)[0], "terminal timed out"
            try:
                more = os.read(self.fd, 2048)
            except OSError:
                more = b""
            if not more:
                # The prompt can contain an out-of-band comparison code.
                assert False, ("pairing closed before prompt", message)
            buf += more
            assert len(buf) < 8192
        return buf.decode()

    def invitation(self, host):
        prompt = self.read("invitation expires")
        match = re.search(rf"https://{re.escape(host)}/sign-in#pair=([0-9a-f]{{32}})", prompt)
        code = re.search(r"\r?\n([BCDFGHJKLMNPQRSTVWXZ]{4}-[BCDFGHJKLMNPQRSTVWXZ]{4})\r?\n", prompt)
        assert match is not None and code is not None, "missing pairing link or code"
        return {"link": match.group(1), "code": code.group(1)}

    def menu(self, host):
        menu = self.read("Enter to finish")
        assert "#login=" not in menu and ".localhost" not in menu
        if host:
            assert "https://" + host + "/" in menu and "Pair a browser" in menu
        else:
            assert "parcela doctor" in menu and "Pair a browser" not in menu and "https://" not in menu

    def choose(self, host, choice):
        self.menu(host)
        os.write(self.fd, choice.encode("ascii") + b"\n")

    def __enter__(self):
        return self

    def __exit__(self, *error):
        os.close(self.fd)
        if error[0] and self.proc.poll() is None:
            self.proc.terminate()
        self.proc.wait(timeout=12)


def approve(browser, host, *, cancel=False, competing=False, replacing=False):
    login = browser.login
    with Terminal(login, menu=not cancel) as terminal:
        if not cancel:
            terminal.choose(host, "p")
        invitation = terminal.invitation(host)
        if competing:
            with Terminal("bob") as second:
                assert second.proc.wait(timeout=10) != 0
            with Browser("bob", host, 2) as second_browser:
                code = invitation["code"]
                other_code = ("C" if code.startswith("B") else "B") + code[1:]
                second_browser.step("wrong-invitation", {"code": other_code})
        if login == "alice" and not cancel:
            browser.step("pair-link", invitation)
            assert terminal.proc.wait(timeout=15) == 0
            return
        code = browser.step("pair", invitation)
        identity = terminal.read("Enter cancels")
        assert code in identity and f"vm-peer-{browser.peer} (user {200+browser.peer})" in identity
        assert ("Approval replaces this device" in identity) == replacing
        os.write(terminal.fd, b"wrong\n" if cancel else code.encode() + b"\n")
        assert (terminal.proc.wait(timeout=15) != 0) == cancel
    if not cancel:
        browser.step("approved")


def devices(login):
    return cli(login, "ui", "--devices")["devices"]


def ssh_bookmark(host):
    with Terminal("alice", menu=True, redirect="stdout") as terminal:
        result = terminal.proc.wait(timeout=6)
        with terminal.proc.stdout as output:
            if host:
                assert result == 0 and output.read() == f"https://{host}/\n".encode()
            else:
                assert result != 0 and not output.read()


def approvals(host):
    running = cli("alice", "up")
    assert running["ready"] and not running["shares"]
    run("alice", "parcela", "ui", "--pair", success=False)
    ssh_bookmark(host)
    for redirect in ("stdin", "stderr"):
        with Terminal("alice", menu=True, redirect=redirect) as terminal:
            assert terminal.proc.wait(timeout=6) == 0
            bookmark = terminal.read("Open this address")
            assert "https://" + host + "/" in bookmark and "#login=" not in bookmark
            assert "Pair a browser" not in bookmark
    with Terminal("alice", menu=True) as terminal:
        terminal.choose(host, "")
        assert terminal.proc.wait(timeout=6) == 0
    assert not devices("alice")
    with Terminal("alice", menu=True) as terminal:
        terminal.choose(host, "l")
        assert ".localhost" in terminal.read("#login=")
        assert terminal.proc.wait(timeout=6) == 0
    for launch in (cli("alice", "ui")["launch"], run("alice", "parcela", "ui")):
        assert ".localhost" in launch and "#login=" in launch and host not in launch
    with Browser("alice", host, 3) as abandoned:
        abandoned.step("start")
        approve(abandoned, host, cancel=True, competing=True)
        assert not devices("alice") and not devices("bob")
        abandoned.step("reject")
    print("PASS copied URL, competing account, noninteractive approval and incorrect code rejected")
    with Browser("alice", host, 1, saved=True) as alice:
        approve(alice, host)
        assert devices("alice") == [{"node": "vm-peer-1", "user": 201, "active": True}]
        alice.step("logout")
        with Browser("alice", host, 1) as clean:
            clean.step("start")
            approve(clean, host, cancel=True, replacing=True)
            clean.step("reject")
        alice.step("open")
        with Terminal("alice") as terminal:
            alice.step("already-approved", terminal.invitation(host))
        print("PASS sign-out survives a bookmark visit and a fresh Brave profile on the same peer needs approval")
        with Browser("bob", host, 2, saved=True) as bob:
            approve(bob, host)
            alice.step("state")
            bob.step("state")
            one = leaf(host)
            (ZONE / "renew").unlink()
            poll(lambda: leaf(host) != one)
            alice.step("state")
            bob.step("state")
            assert devices("bob") == [{"node": "vm-peer-2", "user": 202, "active": True}]
    # Reopen the same profile under a different transport identity. Do
    # not export or import the key, even inside this disposable guest.
    with Browser("alice", host, 3, saved=True) as moved:
        moved.step("denied")
        moved.step("reject")
    print("PASS Brave and Chromium independently paired to two accounts, old session and key rejected on another peer")


def paired_worktrees(browser):
    source = home("alice")
    sibling = source.with_name("sample-paired")
    commit = run("alice", "git", "-C", source, "rev-parse", "HEAD")
    browser.step("git-create")
    first = cli("alice", "-C", sibling, "status")
    assert not first["active"] and first["run"] is None and not first["endpoints"]
    assert run("alice", "git", "-C", sibling, "rev-parse", "HEAD") == commit
    assert not (sibling / "setup-count").exists()
    browser.step("git-keep")
    assert (sibling / "parcela.yaml").read_text() == MANIFEST
    browser.step("git-register")
    second = cli("alice", "-C", sibling, "status")
    assert second["workspace"] != first["workspace"] and second["run"] is None
    print("PASS paired Brave creates a stopped worktree, keeps its folder and registers a fresh workspace")

    # Pause between review and confirmation. Only Alice edits this synthetic checkout.
    browser.step("git-review")
    marker = sibling / ".env"
    run("alice", "python", "-c",
        'import sys; open(sys.argv[1], "x").write("PRIVATE=paired-fixture-only")', marker)
    browser.step("git-refuse")
    assert marker.read_text() == "PRIVATE=paired-fixture-only"
    assert cli("alice", "-C", sibling, "status")["workspace"] == second["workspace"]
    run("alice", "unlink", marker)
    browser.step("git-delete")
    assert not os.path.lexists(sibling)
    assert (source / "parcela.yaml").read_text() == MANIFEST
    assert run("alice", "git", "-C", source, "rev-parse", "main") == commit
    listed = run("alice", "git", "-C", source, "worktree", "list", "--porcelain")
    assert [line for line in listed.splitlines() if line.startswith("worktree ")] == [f"worktree {source}"]
    print("PASS a changed folder survives stale approval, then a fresh review deletes only the clean sibling")


def reopen(host):
    stopped = cli("alice", "status")
    assert not stopped["active"] and not stopped["shares"] and stopped["state"] == "stopped"
    with Browser("alice", host, 1, saved=True) as alice, Browser("bob", host, 2, saved=True) as bob:
        for browser in (alice, bob):
            browser.step("denied")
            browser.step("restore-tabs")
        print("PASS cold boot rejects both old sessions and three tabs per saved profile share one fresh proof")
        alice.step("up")
        assert cli("alice", "status", "--wait")["ready"]
        alice.step("down")
        assert cli("alice", "status")["state"] == "stopped"
        print("PASS no automatic run, confirmed start and stop from the private dashboard")
        if shutil.which("git"):
            paired_worktrees(alice)
        else:
            print("SKIP paired worktree checks require signed Git and its runtime dependencies")

        service = "parcela-agent-" + str(pwd.getpwnam("alice").pw_uid) + ".service"
        alice.step("park")
        subprocess.run(["systemctl", "kill", "-s", "KILL", "--kill-whom=main", service], check=True)
        bob.step("state")
        wait_ready("alice", host)
        alice.step("denied")
        alice.step("bookmark")
        alice.step("park")
        marker("rekey-1")
        time.sleep(0.7)
        alice.step("denied")
        bob.step("state")
        alice.step("bookmark")
        print("PASS agent loss and peer key rotation close only Alice's session")
        alice.step("park")
        bob.step("park")
        offline = marker("offline-1")
        time.sleep(0.6)
        with Browser("alice", host, 3) as pending, Terminal("alice") as prompt:
            code = pending.step("pair", prompt.invitation(host))
            assert code in prompt.read("Enter cancels")
            subprocess.run(["systemctl", "restart", "parcela-edge"], check=True, timeout=35)
            assert prompt.proc.wait(timeout=6) != 0
        print("PASS interrupted comparison releases the browser store without terminal input")
        wait_ready("bob", host)
        bob.step("denied")
        bob.step("bookmark")
        offline.unlink()
        time.sleep(0.6)
        alice.step("denied")
        alice.step("bookmark")
        print("PASS an offline peer does not block another owner during edge recovery")
        with Browser("alice", host, 3) as other:
            approve(other, host)
            assert len(devices("alice")) == 2
            other.step("park")
            alice.step("revoke-other")
            other.step("denied")
            other.step("reject")
            assert devices("alice") == [{"node": "vm-peer-1", "user": 201, "active": True}]
            bob.step("state")
        print("PASS dashboard revocation denies the selected peer and preserves both other sessions")
        alice.step("park")
        bob.step("park")
        subprocess.run(["systemctl", "stop", "parcela-edge", "parcela-https.socket"],
                       check=True, timeout=35)
        def audit(owner):
            return cli(owner, "ui", "--devices")
        poll(lambda: not audit("alice")["connected"])
        ssh_bookmark(None)
        with Terminal("alice", menu=True) as terminal:
            terminal.choose(None, "p")
            assert terminal.proc.wait(timeout=6) != 0
        suspended = cli("alice", "ui", "--revoke", "vm-peer-1")
        assert suspended["pending"] and suspended["suspended"] == "vm-peer-1"
        assert "parcela ui --revoke vm-peer-1" in suspended["next"]
        assert devices("alice") == [{"node": "vm-peer-1", "user": 201, "active": False}]
        assert audit("alice")["history"][-1]["decision"] == "owner_suspended"
        assert not audit("bob")["history"]
        subprocess.run(["systemctl", "start", "parcela-edge"], check=True, timeout=35)
        for login in PEERS:
            wait_ready(login, host)
        alice.step("denied")
        alice.step("reject")
        bob.step("denied")
        bob.step("bookmark")
        assert cli("alice", "ui", "--revoke", "vm-peer-1") == {"revoked":"vm-peer-1"}
        history = audit("alice")["history"]
        assert history[-1]["decision"] == "removed"
        assert all(set(e) == {"node", "user", "at_unix", "decision"} and e["user"] in (201, 203)
                   for e in history)
        assert not audit("bob")["history"]
        print("PASS offline suspension, explicit removal after reconnection and account-private history")
        alice.step("denied")
        alice.step("reject")
        bob.step("state")
        assert not devices("alice") and devices("bob")
        bob.step("park")
        removed = marker("identity-2")
        poll(lambda: not devices("bob"))
        # The transport refuses all sockets while the identity is absent.
        # Bring it back before testing the old session and browser key.
        removed.unlink()
        poll(lambda: leaf(host, 2))
        bob.step("denied")
        bob.step("reject")
        print("PASS new authentication after reboot, stale cookies rejected and revocation isolated to the owner")


def replace_enrollment(host):
    policy = json.loads(APPROVED.read_text())["tailnet"]
    with Browser("alice", host, 1) as former, Browser("bob", host, 2) as bob:
        approve(former, host)
        approve(bob, host)
        unchanged = devices("bob")
        assert unchanged and devices("alice")
        former.step("park")
        bob.step("park")
        disabled = operator("--disable", "alice")
        old = Path(next(a["state"] for a in disabled["accounts"] if a["login"] == "alice"))
        assert not old.exists()
        assert (Path("/var/lib/parcela/retired") / old.parent.name / "state/browsers").is_dir()
        operator("--reenroll", "alice")
        provision(policy)
        for login in PEERS:
            wait_ready(login, host)
        former.step("denied")
        former.step("reject")
        assert not devices("alice")
        bob.step("denied")
        bob.step("bookmark")
        assert devices("bob") == unchanged
        with Browser("alice", host, 1) as replacement:
            approve(replacement, host)
            former.step("reject")
            bob.step("state")
            replacement.step("state")
        print("PASS replacement account must pair afresh while the other account retains its browser approval")


def main():
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    if serial == "device-install":
        host = prepare()
        # Only the two-boot dashboard fixture needs a repository. Other modes
        # import prepare() and must keep their ordinary directory checkouts.
        if shutil.which("git"):
            repo = ("git", "-C", home("alice"))
            run("alice", *repo, "init", "--quiet", "--initial-branch=main")
            run("alice", *repo, "add", "parcela.yaml")
            run("alice", *repo, "-c", "user.name=Alice", "-c", "user.email=alice@example.test",
                "commit", "--quiet", "-m", "Fixture application")
        approvals(host)
        shutil.copytree(ZONE, SAVED)
    else:
        assert serial == "device-reboot"
        shutil.copytree(SAVED, ZONE)
        for path in [ZONE, *ZONE.iterdir()]:
            edge_file(path)
        host = json.loads(APPROVED.read_text())["tailnet"]["device"]["fqdn"]
        for login in PEERS:
            wait_ready(login, host)
        assert not list(Path("/run/systemd/sessions").glob("[0-9]*"))
        assert leaf(host)
        reopen(host)
        replace_enrollment(host)
        print("PASS no-login cold boot reopens the same protected device and agent channels")

        # Last check on the throwaway, networkless second boot. The synthetic
        # dashboard certificate is valid for a day. No new leaf can replace
        # it after this guest-only time jump. Keep the existing channel live.
        with Terminal("alice", menu=True) as terminal:
            terminal.menu(host)
            time.clock_settime(time.CLOCK_REALTIME, time.time() + 2 * 86400)
            remote = diagnosis("alice")["remote_dashboard"]
            assert not remote["ready"] and not remote["url"]
            assert remote["reason"] == "certificate_unavailable"
            assert cli("alice", "ui", "--devices")["connected"]
            os.write(terminal.fd, b"p\n")
            assert "parcela doctor" in terminal.read("parcela doctor")
            assert terminal.proc.wait(timeout=6) != 0
        with Terminal("alice") as direct:
            assert "parcela doctor" in direct.read("parcela doctor")
            assert direct.proc.wait(timeout=6) != 0
        print("PASS expired dashboard TLS refuses a stale menu and a direct pairing request")


if __name__ == "__main__":
    main()
