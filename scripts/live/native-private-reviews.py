"""Two offline boots. Use the installed review service with no GitHub requests."""
import grp
import http.client
import json
import os
from pathlib import Path
import pwd
import secrets
import shutil
import signal
import socket
import ssl
import stat
import subprocess
from urllib.parse import parse_qs, urlsplit

from accounts import poll, run
from device import (APPROVED, CURRENT, PEERS, ROOT, SAVED, STAGE, ZONE,
                    diagnosis, edge_file, leaf, marker, operator, prepare, provision, wait_ready)
from faults import interrupt
from private_apps import install_leaf, operator_zone

UNIT = "parcela-review.service"
FILE = Path("/etc/systemd/system", UNIT)
RUNTIME = Path("/run/parcela/review")
STATE = Path("/var/lib/parcela/review")
CREDS = STATE / "credentials"
CONFIG = Path("/etc/parcela/review")
MACHINE = Path("/etc/parcela/machine.yaml")
ROLE = "parcela-review"
CONTROL = "review.parcela.test"
PREVIEW = "apps.preview.test"
POLICY = {
    "owner": "alice", "control": CONTROL,
    "peers": {"vm-peer-1": 201},
    "github": {"client_id": "FixtureClientId", "repository": 42, "slug": "hidden/repository",
               "installation": 24, "authors": [3], "reviewers": [2]},
}


def check(*args):
    return subprocess.run(args, check=True, stdin=subprocess.DEVNULL, timeout=40,
                          text=True, stdout=subprocess.PIPE).stdout


def pid(unit=UNIT):
    return int(check("systemctl", "show", unit, "-p", "MainPID", "--value").strip() or "0")


def account():
    used = {g.gr_gid for g in grp.getgrall()} | {u.pw_uid for u in pwd.getpwall()}
    uid = str(next(value for value in range(950, 201, -1) if value not in used))
    check("groupadd", "--system", "--gid", uid, ROLE)
    check("useradd", "--system", "--gid", uid, "--uid", uid, "--no-create-home",
          "--home-dir", "/nonexistent", "--shell", "/usr/bin/nologin", ROLE)
    STATE.mkdir(mode=0o755)
    CREDS.mkdir(mode=0o700)
    shutil.chown(CREDS, ROLE, ROLE)
    key = CREDS / "github.pem"
    secret = CREDS / "client.secret"
    check("openssl", "genrsa", "-out", str(key), "2048")
    secret.write_text(secrets.token_hex(32))
    for path in [key, secret]:
        path.chmod(0o400)
        shutil.chown(path, ROLE, ROLE)
    with open("/etc/hosts", "a") as hosts:
        hosts.write(f"\n100.64.77.1 {CONTROL} {CONTROL}.\n")
    install_leaf(operator_zone(CONTROL), CONTROL)


def check_file(path, owner, group, mode):
    entry = path.lstat()
    assert (entry.st_uid, entry.st_gid, stat.S_IMODE(entry.st_mode)) == (owner, group, mode), path


def check_ownership():
    review = pwd.getpwnam(ROLE)
    uid = review.pw_uid
    edge = pwd.getpwnam("parcela-edge").pw_uid
    assert uid == review.pw_gid and uid not in [0, edge]
    assert pid() > 1 and Path(f"/proc/{pid()}").stat().st_uid == uid
    check_file(RUNTIME, uid, edge, 0o2750)
    check_file(RUNTIME / "control.sock", uid, edge, 0o660)
    check_file(CONFIG / "settings.json", 0, uid, 0o440)
    check_file(CONFIG / "peers.json", 0, edge, 0o440)
    for path in ["github.pem", "client.secret"]:
        check_file(CREDS / path, uid, uid, 0o400)
    for user in [*PEERS, "observer", "parcela-edge", "parcela-issuer"]:
        for private in [CREDS / "github.pem", CREDS / "client.secret", CONFIG / "settings.json"]:
            run(user, "test", "-r", private, success=False)
        if user != "parcela-edge":
            run(user, "test", "-w", RUNTIME / "control.sock", success=False)
            run(user, "test", "-r", CONFIG / "peers.json", success=False)
    run(ROLE, "test", "-r", CONFIG / "peers.json", success=False)
    run(ROLE, "test", "-r", "/var/lib/parcela/edge/tsnet/parcela-device.json", success=False)
    run("alice", CURRENT, "__review", success=False)
    assert "hidden/repository" not in MACHINE.read_text() and "vm-peer-1" not in MACHINE.read_text()
    assert CREDS.joinpath("client.secret").read_bytes() not in Path("/var/lib/parcela/installation.json").read_bytes()
    assert check("systemctl", "show", UNIT, "-p", "PrivateDevices", "--value").strip() == "yes"
    print("PASS unprivileged review service, private App inputs and policy views, edge-only socket, no VM device")


def browse(peer=1, path="/", post=False):
    ctx = ssl.create_default_context(cafile=ROOT)
    ctx.set_alpn_protocols(["http/1.1"])
    with socket.create_connection(("127.0.0.1", 36440 + peer), 3) as raw:
        with ctx.wrap_socket(raw, server_hostname=CONTROL) as tls:
            conn = http.client.HTTPConnection(CONTROL, 443, timeout=3)
            conn.sock = tls
            headers = {"Sec-Fetch-Dest": "document", "Sec-Fetch-Mode": "navigate",
                       "Sec-Fetch-User": "?1", "Sec-Fetch-Site": "same-origin"}
            if post:
                headers.update({"Origin": "https://" + CONTROL,
                                "Content-Type": "application/x-www-form-urlencoded"})
            conn.request("POST" if post else "GET", path, headers=headers)
            response = conn.getresponse()
            return response.status, response.headers, response.read()


def ready(peer=1):
    status, headers, body = browse(peer)
    if status != 200:
        return False
    assert "no-store" in headers.get("cache-control", "")
    assert b"Sign in with GitHub" in body and b"Signing in never starts a preview" in body
    assert b"hidden/repository" not in body and b"FixtureClientId" not in body
    assert b"Launch and open" not in body
    return True


def denied(peer):
    try:
        return browse(peer)[0] in (403, 421)
    except (OSError, http.client.HTTPException):
        return True


def login(peer):
    code, headers, _ = browse(peer, "/login", True)
    assert code == 303, code
    url = urlsplit(headers.get("location", ""))
    args = parse_qs(url.query)
    assert (url.scheme, url.netloc, url.path) == ("https", "github.com", "/login/oauth/authorize")
    assert args.get("client_id") == ["FixtureClientId"]
    assert args.get("redirect_uri") == ["https://" + CONTROL + "/github/callback"]
    assert args.get("state") and args.get("code_challenge_method") == ["S256"]
    cookie = headers.get("set-cookie", "")
    assert all(value in cookie for value in ["__Host-parcela-review-login=", "Secure", "HttpOnly", "SameSite=Lax"])
    assert browse(peer, "/inbox", True)[0] == 403
    # No redirect is ever followed. There is no external network.
    print("PASS one assigned reviewer sees read-only sign-in, exact callback, browser binding and private inbox denial")


def first():
    host = prepare()
    account()
    policy = json.loads(APPROVED.read_text())["tailnet"]
    policy.update(names="domains", review=POLICY)
    assert not FILE.exists() and not RUNTIME.exists()
    # The Cargo VM feature by itself must leave the inbox read-only.
    policy["review"]["zone"] = PREVIEW
    policy["review"]["github"]["execution"] = {
        "budget_id": "f4c21b27-dbd3-4852-afe1-b732dd2da355",
        "manifest_sha256": "a" * 64, "emulator_sha256": "b" * 64,
        "max_lifetime_seconds": 100,
    }
    provision(policy, success=False)
    assert not FILE.exists() and not CONFIG.exists()
    del policy["review"]["github"]["execution"]
    # Nor can a zone on its own opt a read-only enrollment into execution.
    provision(policy, success=False)
    assert not FILE.exists() and not CONFIG.exists()
    del policy["review"]["zone"]
    FILE.write_text("# foreign job\n")
    provision(policy, success=False)
    assert FILE.read_text() == "# foreign job\n" and not CONFIG.exists()
    FILE.unlink()
    preview = operator("--policy", APPROVED, "--plan")
    assert preview["plan"] and preview["review"]["inbox"]
    assert not preview["review"]["execution"] and preview["review"]["ready"] is None
    assert "hidden/repository" not in json.dumps(preview) and "vm-peer-1" not in json.dumps(preview)
    assert {str(CONFIG / name) for name in ["settings.json", "peers.json"]} <= set(preview["files"])
    assert not FILE.exists() and not CONFIG.exists()
    interrupt([CURRENT, "install", "--policy", APPROVED], "first protected reviewer file",
              lambda: (CONFIG / "peers.json").is_file())
    assert not (CONFIG / "settings.json").exists()
    assert provision(policy)["resuming"]
    for user in PEERS:
        wait_ready(user, host)
    poll(ready, 25)
    assert "preview_zone" not in json.loads(MACHINE.read_text())["tailnet"]["review"]
    assert not Path("/var/lib/parcela/edge/certificates", PREVIEW).exists()
    print("PASS exact inbox certificate only, foreign unit refused, dry plan inert, interrupted enablement resumed")
    check_ownership()
    assert diagnosis("alice")["review_inbox"] == {"host": CONTROL, "read_only": True}
    assert not diagnosis("bob").get("review_inbox")
    assert denied(2) and denied(3)
    login(1)
    assert leaf(host, 2) and not provision(policy)["changed"]
    old = pid()
    edge = pid("parcela-edge")
    os.kill(old, signal.SIGKILL)
    poll(lambda: pid() not in [0, old])
    poll(ready)
    assert edge == pid("parcela-edge") and leaf(host, 2)
    print("PASS a killed review service restarts on a fresh link while the edge and dashboard stay up")
    membership = CONFIG / "peers.json"
    saved = membership.with_name("missing")
    membership.rename(saved)
    poll(lambda: denied(1))
    assert leaf(host, 2) and pid("parcela-edge") == edge
    saved.rename(membership)
    poll(ready, 15)
    assert denied(2) and pid("parcela-edge") == edge
    print("PASS losing the pinned peer list suspends reviews and exact restoration restores only fresh admission")
    offline = marker("offline-1")
    poll(lambda: denied(1))
    assert leaf(host, 2) and denied(2)
    offline.unlink()
    poll(ready)
    assert denied(2)
    print("PASS reviewer transport loss and fresh admission remain independent of dashboard access")
    policy["review"]["peers"] = {"vm-peer-2": 202}
    old = pid()
    provision(policy)
    poll(lambda: ready(2), 25)
    assert pid() not in [0, old] and denied(1)
    print("PASS a peer change rotates the enrollment and withdraws the previous reviewer")
    shutil.copytree(ZONE, SAVED)


def second():
    shutil.copytree(SAVED, ZONE)
    for path in [ZONE, *ZONE.iterdir()]:
        edge_file(path)
    policy = json.loads(APPROVED.read_text())["tailnet"]
    host = policy["device"]["fqdn"]
    wait_ready("alice", host)
    poll(lambda: ready(2), 25)
    assert denied(1) and not list(Path("/run/systemd/sessions").glob("[0-9]*"))
    print("PASS installed private review site returns after a cold boot without login")
    grant = json.loads(MACHINE.read_text())["tailnet"]["review"]["grant"]
    disabled = dict(policy)
    del disabled["review"]
    provision(disabled)
    wait_ready("alice", host)
    assert not diagnosis("alice").get("review_inbox")
    assert leaf(host, 2) and denied(2) and not FILE.exists() and not RUNTIME.exists()
    assert Path(f"/run/parcela/retired/review-{grant}").is_dir()
    assert not list(CONFIG.glob("*.json")) and (CREDS / "client.secret").is_file()
    print("PASS disable retires the exact service and policy, retains private credentials and preserves dashboard")
    policy["dashboard"] = []
    policy["acknowledge_public_ct"] = False
    provision(policy)
    poll(lambda: ready(2), 25)
    assert not diagnosis("alice").get("remote_dashboard")
    assert json.loads(MACHINE.read_text())["tailnet"]["review"]["grant"] != grant
    assert denied(1)
    login(2)
    print("PASS inbox-only enrollment uses operator TLS without dashboard pairing or a Service")
    report = json.loads(check(STAGE, "--json", "uninstall"))
    assert report["tailnet"]["logout"] == "logged_out"
    assert not report["review"]["inbox"] and str(CREDS) in report["retained"]
    assert not FILE.exists() and not RUNTIME.exists() and not list(CONFIG.glob("*.json"))
    assert (CREDS / "github.pem").is_file() and not Path(CURRENT).exists() and denied(2)
    print("PASS uninstall withdraws the private site, signs out the test device and retains administrator inputs")


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    {"device-install": first, "device-reboot": second}[serial]()
