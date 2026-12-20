"""Independent KVM boots of the same Linux installation, with a private disk."""
import contextlib
import grp
import hashlib
import http.client
import json
import os
from pathlib import Path
import pwd
import signal
import socket
import ssl
import subprocess

import accounts as fixture
from faults import interrupt

STAGE = "/opt/parcela/staging/parcela"
OLDER = STAGE + ".older"
SAVED = Path("/disk/checkpoint")
BOOT = Path("/proc/sys/kernel/random/boot_id")
ROOT = Path("/etc/parcela/root.crt")
POLICY = Path("/etc/parcela/machine.yaml")
ENROLL = ("install", "--account", "alice", "--account", "bob")
INITIAL = (*ENROLL, "--port", "443")
UPDATE = ("install", "--port", str(fixture.PORT))
STATE = Path("/var/lib/parcela")
RECEIPT = STATE / "installation.json"
SWITCH = STATE / "switching"
FENCE = STATE / "prepare-fence.json"
RUNTIME = Path("/run/parcela")
REGISTRY = STATE / "edge" / "registry.sqlite3"
KEY = STATE / "maintenance/root.pem"
SIGNER = STATE / "signer/issuer.pem"
BINARY = Path("/opt/parcela/bin/parcela")
LINK = Path("/usr/local/bin/parcela")
TMPFILES = Path("/etc/tmpfiles.d/parcela.conf")
UNITS = Path("/etc/systemd/system")
EDGE = UNITS / "parcela-edge.service"
SOCKET = UNITS / "parcela-https.socket"
ISSUER = UNITS / "parcela-issuer.service"
ENABLED = [UNITS / ("sockets.target.wants" if p == SOCKET else "multi-user.target.wants") / p.name
           for p in (EDGE, ISSUER, SOCKET)]


def admin(*args, artifact=STAGE, error=None):
    proc = subprocess.run([artifact, *args], capture_output=True, text=True, timeout=32)
    if error is not None:
        assert proc.returncode and error in proc.stderr, (args, proc.returncode, proc.stderr[-650:])
        return
    assert proc.returncode == 0, (args, proc.returncode, proc.stderr[-650:])
    return json.loads(proc.stdout)


def snapshot():
    """Detect replacements, permission changes and side effects of --plan."""
    paths = (STATE, ROOT.parent, RECEIPT, SWITCH, FENCE, POLICY, ROOT, KEY, SIGNER,
             REGISTRY, BINARY, LINK, TMPFILES, EDGE, ISSUER, SOCKET, *ENABLED,
             Path("/etc/passwd"), Path("/etc/group"))
    values = {}
    for path in paths:
        if os.path.lexists(path):
            info = path.lstat()
            # A running edge can observe a policy change during the probe.
            values[path] = (info.st_ino, info.st_uid, info.st_gid, info.st_mode,
                            None if path == REGISTRY else info.st_ctime_ns)
    return values


def refused(args, error):
    before = snapshot()
    for flags in (("--plan",), ()):
        admin(*args, *flags, error=error)
        assert snapshot() == before


def listener(ip, port):
    sock = socket.socket(socket.AF_INET6 if ":" in ip else socket.AF_INET)
    if ip == "::":
        sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
    sock.bind((ip, port))
    sock.listen()
    return sock


@contextlib.contextmanager
def incumbent():
    directory = Path("/opt/incumbent")
    config = directory / "Caddyfile"
    config.write_text("""{
    admin off
    auto_https off
    persist_config off
}
http://127.0.0.2:32443 {
    bind 127.0.0.2
    respond "independent"
}
""")
    original = config.stat().st_ctime_ns
    with subprocess.Popen(["setpriv", "--reuid=observer", "--regid=observer", "--init-groups",
                           "env", "HOME=/home/observer", directory / "caddy", "run", "--config", config],
                          stderr=subprocess.DEVNULL) as proc:
        def serving():
            assert proc.poll() is None and config.stat().st_ctime_ns == original
            with contextlib.closing(http.client.HTTPConnection("127.0.0.2", fixture.PORT, timeout=3)) as c:
                c.request("GET", "/")
                response = c.getresponse()
                assert response.status == 200 and response.read() == b"independent"
                return True
        try:
            fixture.poll(serving)
            yield
            serving()
        finally:
            proc.terminate()
            proc.wait(timeout=8)
    print("PASS independent Caddy process, config and endpoint on 127.0.0.2 stayed intact")


def preflight():
    assert not RECEIPT.exists() and not ROOT.parent.exists()
    with listener("::", 443) as dual, listener("0.0.0.0", 1443):
        refused(INITIAL, "TCP [::]:443 is already held")
        refused(ENROLL, "TCP 0.0.0.0:1443 is already held")
        assert dual.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN)
    with listener("::1", 443):
        refused(INITIAL, "TCP [::1]:443 is already held")
    shadow = Path("/usr/bin/parcela")
    assert not os.path.lexists(shadow)
    shadow.write_text("unmanaged")
    refused(INITIAL, "shadow this installation")
    assert shadow.read_text() == "unmanaged"
    shadow.unlink()
    stale = UNITS / "parcela-http.socket"
    stale.write_text("[Socket]\nListenStream=127.0.0.1:32449\n")
    refused(INITIAL, "legacy job parcela-http.socket")
    stale.unlink()
    idle = UNITS / "incumbent.socket"
    idle.write_text("[Socket]\nListenStream=[::1]:443\n[Install]\nWantedBy=sockets.target\n")
    subprocess.run(["systemctl", "enable", idle.name], check=True)
    refused(INITIAL, "TCP [::1]:443 is already held by incumbent.socket")
    assert subprocess.check_output(["systemctl", "show", "-P", "ActiveState", idle.name]).strip() == b"inactive"
    subprocess.run(["systemctl", "disable", idle.name], check=True)
    idle.unlink()
    print("PASS simultaneous wildcards, exact IPv6, idle systemd socket, stale relay and old CLI refused")


def pending():
    return json.loads(RECEIPT.read_text())["pending"] if RECEIPT.exists() else None


def stage(name):
    return name + " receipt", lambda: (pending() or {}).get("stage") == name


def created(*paths):
    return [(str(p), lambda p=p: os.path.lexists(p)) for p in paths]


def removed(*paths):
    return [("remove " + str(p), lambda p=p: not os.path.lexists(p)) for p in paths]


def replaced(path):
    inode = path.stat().st_ino
    return f"replace {path}", lambda: path.stat().st_ino != inode


def finish(args, artifact=STAGE):
    # Losing the reply after publication must leave no work outstanding.
    interrupt([artifact, *args], "final receipt", lambda: pending() is None)
    before = snapshot()
    status = admin(args[0], "--plan", artifact=artifact)
    assert not status["resuming"] and not status["changed"] and status["pending_stage"] is None
    assert snapshot() == before


def cuts(args, checkpoints, artifact=STAGE):
    for label, ready in checkpoints:
        interrupt([artifact, *args], label, ready)
        before = snapshot()
        change = pending()
        plan = admin(*args, "--plan", artifact=artifact)
        assert snapshot() == before
        assert plan["resuming"] and plan["changed"] and plan["plan"]
        assert plan["pending_stage"] == change["stage"] and plan["operation"] == args[0]
        assert not plan["trust"]["changed"] and plan["audiences"] == ["loopback"]
        assert all(proof not in json.dumps(plan) for proof in change["proofs"].values())
        moves = plan["retirements"]
        assert len(moves) == len(change["retirements"])
        for move in moves:
            source, dest = Path(move["source"]), Path(move["destination"])
            assert str(source) in change["retirements"]
            if source.exists():
                assert not dest.exists() and move["state"] == "pending"
            else:
                assert dest.is_dir() and move["state"] == "retired"


def gates(identifier):
    return (STATE / "accounts" / identifier, STATE / "approvals" / identifier, RUNTIME / identifier)


def accounts(machine):
    return {a["login"]: a for a in machine["accounts"]}


def pid(role):
    value = int(subprocess.check_output(["systemctl", "show", "-P", "MainPID", role]))
    assert value > 1 and Path(f"/proc/{value}").stat().st_uid == pwd.getpwnam(role).pw_uid
    return value


def check_image(source, deployment):
    expected = hashlib.sha256(Path(source).read_bytes()).hexdigest()
    assert deployment["sha256"] == expected == hashlib.sha256(BINARY.read_bytes()).hexdigest()


def provision():
    claiming = [stage("claiming"), *created(SWITCH, EDGE, SOCKET, ISSUER), stage("provisioning")]
    cuts(INITIAL, claiming, OLDER)
    machine = pending()["next"]["machine"]
    enrollments = accounts(machine)
    dirs = []
    for user in fixture.USERS:
        parent, approval, runtime = gates(enrollments[user]["id"])
        dirs.extend((parent, parent / "state", approval, runtime))
    proofs = [gates(a["id"])[0] / "proof" for a in machine["accounts"]]
    writes = [
        ("systemd-sysusers", lambda: "parcela-edge:" in Path("/etc/passwd").read_text()),
        *created(STATE / "maintenance", STATE / "signer", STATE / "edge", STATE / "approvals",
                 RUNTIME, RUNTIME / "edge", RUNTIME / "issuer", *dirs, *proofs, REGISTRY),
        stage("ready"), *created(KEY, SIGNER, ROOT, BINARY, TMPFILES, *ENABLED, LINK, POLICY),
        *removed(SWITCH),
    ]
    cuts(INITIAL, writes, OLDER)
    finish(INITIAL, OLDER)
    assert json.loads(POLICY.read_text()) == machine
    assert not admin(*INITIAL, artifact=OLDER)["changed"]
    print(f"PASS fresh installation recovered after {len(claiming) + len(writes) + 1} durable writes")


def upgrade():
    before = json.loads(RECEIPT.read_text())["installed"]
    check_image(OLDER, before)
    with contextlib.ExitStack() as held:
        def collide():
            held.enter_context(listener("::1", fixture.PORT))
        interrupt([STAGE, *UPDATE], "preflight before systemd bind", SWITCH.exists, collide)
        assert json.loads(RECEIPT.read_text())["installed"] == before
        assert not pending() and not SWITCH.exists() and not FENCE.exists()
        assert not admin(*INITIAL, artifact=OLDER)["changed"]
    print("PASS late bind conflict rolled back to the original artifact, policy and loopback 443")
    prior = [pid("parcela-edge"), pid("parcela-issuer")]
    initial = BINARY.stat().st_ino
    # Stop during handover and again while rolling it back, after the old
    # sockets return but before starting the edge. No HTTPS request may
    # trigger socket activation while we check the installer's retry.
    writes = [stage("claiming"), *created(FENCE, SWITCH),
              ("new socket unit", lambda: f":{fixture.PORT}" in SOCKET.read_text()), *removed(SWITCH)]
    cuts(UPDATE, writes)
    assert pending()["stage"] == "claiming" and FENCE.exists()
    assert subprocess.check_output(["systemctl", "show", "-P", "ActiveState", EDGE.name]).strip() == b"inactive"
    override = UNITS / (EDGE.name + ".d") / "operator.conf"
    override.parent.mkdir()
    override.write_text("[Service]\n")
    admin(*UPDATE, error="override")
    assert override.exists() and FENCE.exists()
    override.unlink()
    override.parent.rmdir()
    # The old deployment must be live again before dropping the fence.
    cuts(UPDATE, removed(FENCE))
    assert pid("parcela-edge") != prior[0] and pid("parcela-issuer") == prior[1]
    assert json.loads(RECEIPT.read_text())["installed"] == before
    assert json.loads(POLICY.read_text()) == before["machine"] and BINARY.stat().st_ino == initial
    cuts(UPDATE, [stage("provisioning")])
    admin(*UPDATE, "--plan", artifact=OLDER, error="same staged administrator executable")
    admin("uninstall", "--plan", error="finish the pending install first")
    rest = [stage("ready"), ("new image", lambda: BINARY.stat().st_ino != initial),
            ("new policy", lambda: json.loads(POLICY.read_text())["local"]["port"] == fixture.PORT),
            *removed(SWITCH), stage("applied"), *removed(FENCE)]
    cuts(UPDATE, rest)
    finish(UPDATE)
    after = json.loads(RECEIPT.read_text())["installed"]
    check_image(STAGE, after)
    assert after["sha256"] != before["sha256"] and after["fingerprint"] == before["fingerprint"]
    assert after["machine"]["accounts"] == before["machine"]["accounts"]
    assert all(old != pid(role) for old, role in zip(prior, ("parcela-edge", "parcela-issuer")))
    with listener("127.0.0.1", 443), listener("::1", 443):
        assert not admin(*UPDATE)["changed"]
    # Include fence removal, the provisioning checkpoint and the final receipt.
    total = len(writes) + len(rest) + 3
    print(f"PASS rollback restored the idle edge, artifact and port update recovered after {total} writes")


def rotate():
    args = ("install", "--rotate-intermediate")
    edge, signer = pid("parcela-edge"), pid("parcela-issuer")
    root = ROOT.read_bytes()
    writes = [stage("claiming"), stage("provisioning"), stage("ready"), replaced(SIGNER)]
    cuts(args, writes)
    new_key = SIGNER.read_bytes()
    cuts(args, [replaced(POLICY)])
    finish(args)
    assert ROOT.read_bytes() == root and SIGNER.read_bytes() == new_key
    assert pid("parcela-edge") == edge and pid("parcela-issuer") != signer
    print("PASS six interrupted rotation writes changed the intermediate once and retained the edge")


def dirty_registry():
    # Prevent automatic recovery until the real boot. Never open a writable
    # registry as root. Spill a transaction as the guest edge UID, then die
    # before committing. SQLite must roll it back before the edge can open.
    edge = pid("parcela-edge")
    os.kill(edge, signal.SIGSTOP)
    fixture.poll(lambda: Path(f"/proc/{edge}/stat").read_text().split()[2] == "T")
    code = """
from pathlib import Path
import os, signal, sqlite3, sys
path = Path(sys.argv[1])
db = sqlite3.connect(path)
assert db.execute("PRAGMA journal_mode").fetchone()[0] == "delete"
assert db.execute("SELECT count(*) FROM runs WHERE plan IS NOT NULL").fetchone()[0] == 4
db.executescript('''
    PRAGMA synchronous=FULL;
    PRAGMA cache_size=1;
    BEGIN IMMEDIATE;
    UPDATE machine SET id='incomplete-lifecycle-transaction';
    CREATE TABLE partial(payload BLOB);
    INSERT INTO partial VALUES (zeroblob(131072));
''')
assert db.in_transaction and b"incomplete-lifecycle-transaction" in path.read_bytes()
os.kill(os.getpid(), signal.SIGKILL)
"""
    writer = subprocess.run(["setpriv", "--reuid=parcela-edge", "--regid=parcela-edge",
                             "--init-groups", "python", "-c", code, REGISTRY], timeout=10)
    assert writer.returncode == -signal.SIGKILL
    assert REGISTRY.with_suffix(".sqlite3-journal").stat().st_size > 512


def strand_stop():
    folder = fixture.home("bob").with_name("stop-check")
    manifest = """version: 1
project: stop-check
services:
  worker:
    command: exec /usr/bin/sleep 900
    stop: 'echo attempt >> stop-count; test -e allow-stop'
"""
    fixture.run("bob", "mkdir", "-m", "700", folder)
    fixture.run("bob", "sh", "-c", 'printf "%s" "$1" >"$2"', "sh", manifest, folder / "parcela.yaml")
    started = fixture.cli("bob", "-C", folder, "up")
    stop = ("-w", started["workspace"], "down", "--if-run", started["run"])
    assert "cleanup_failed" in fixture.cli("bob", *stop, success=False)["error"]
    fixture.cli("bob", *stop, "--confirm-previous-stop", success=False)
    assert fixture.cli("bob", "-w", started["workspace"], "status")["cleanup_failed"]
    assert (folder / "stop-count").read_text() == "attempt\n"
    return {"workspace": started["workspace"], "run": started["run"]}


def release_previous_stop(old):
    folder = fixture.home("bob").with_name("stop-check")
    target = ("-w", old["workspace"])
    stop = (*target, "down", "--if-run", old["run"])
    confirm = (*stop, "--confirm-previous-stop")
    status = fixture.cli("bob", *target, "status")
    assert status["active"] and status["reason"].startswith("previous_stop_pending")
    assert "worker" in status["next"] and " ".join(confirm) in status["next"]
    assert "previous_stop_pending" in fixture.cli("bob", *stop, success=False)["error"]
    fixture.run("bob", "touch", folder / "allow-stop")
    released = fixture.cli("bob", *confirm)
    assert not released["active"] and released["state"] == "stopped"
    assert (folder / "stop-count").read_text() == "attempt\n"
    fresh = fixture.cli("bob", *target, "up")
    assert fresh["run"] != old["run"]
    assert "run_changed" in fixture.cli("bob", *confirm, success=False)["error"]
    assert fixture.cli("bob", *target, "status")["ready"]
    fixture.cli("bob", *target, "down", "--if-run", fresh["run"])
    assert (folder / "stop-count").read_text() == "attempt\nattempt\n"


def interrupt_teardown(origin, headers):
    folder = fixture.home("alice").with_name("last-run")
    manifest = fixture.MANIFEST.replace("project: sample", "project: last-run").replace(
        "hooks:\n", "hooks:\n  teardown:\n    command: 'echo started >> final-count; exec sleep 900'\n")
    fixture.run("alice", "mkdir", "-m", "700", folder)
    fixture.run("alice", "sh", "-c", 'printf "%s" "$1" >"$2"', "sh", manifest, folder / "parcela.yaml")
    started = fixture.cli("alice", "-C", folder, "up")
    workspace = started["workspace"]
    fixture.cli("alice", "-w", workspace, "down", "--if-run", started["run"])
    path = "/api/workspaces/" + workspace
    plan = json.loads(fixture.request(origin, path + "/plan", headers=headers)[1])
    params = {"digest": plan["digest"], "review": plan["data"]["teardown"]["review"]}
    permit = fixture.prepare_action(origin, headers, path, plan["revision"], "teardown", params)
    fixture.request(origin, path + "/teardown", permit, headers=headers)
    fixture.poll(lambda: (folder / "final-count").is_file())
    running = fixture.cli("alice", "-w", workspace, "status")
    assert running["teardown"] == "running"
    # Stage the recorded state of a failed drain. Keep the real supervisor
    # and child identities intact until the VM actually loses power.
    owner = running["owner_pid"]
    os.kill(owner, signal.SIGSTOP)
    fixture.poll(lambda: Path(f"/proc/{owner}/stat").read_text().split()[2] == "T")
    record = Path(running["environment_file"]).parent / "owner.json"
    report = json.loads(record.read_text())
    assert "teardown" in report["children"]
    report.update(phase="uncertain", error="fixture could not verify drain")
    record.write_text(json.dumps(report))
    # A frozen owner could receive SIGCONT and TERM during guest shutdown
    # and replace this specific fixture with a genuine cancellation.
    os.kill(owner, signal.SIGKILL)
    assert fixture.cli("alice", "-w", workspace, "status")["state"] == "uncertain"
    error = fixture.cli("alice", "-w", workspace, "down", "--if-run", running["run"], success=False)
    assert "cleanup_uncertain" in error["error"]
    print("PASS a staged uncertain final run blocks same-boot release before power loss")
    return {"workspace": workspace, "record": str(record)}


def retire_teardown(workspace):
    def read():
        return fixture.cli("alice", "-w", workspace, "status")

    fixture.poll(lambda: not read()["active"])
    stopped = read()
    assert stopped["teardown"] == "unconfirmed" and stopped["reason"] == "retirement_pending", stopped
    assert "teardown_interrupted" in stopped["teardown_error"], stopped["teardown_error"]
    assert "retirement_pending" in fixture.cli("alice", "-w", workspace, "up", success=False)["error"]
    origin, headers = fixture.dashboard("alice")
    path = "/api/workspaces/" + workspace
    plan = json.loads(fixture.request(origin, path + "/retirement", headers=headers)[1])
    permit = fixture.prepare_action(origin, headers, path, plan["revision"], "retire", {"digest": plan["digest"]})
    done = json.loads(fixture.request(origin, path + "/retire", permit, headers=headers)[1])
    assert done["retired"] == workspace
    assert (fixture.home("alice").with_name("last-run") / "final-count").read_text() == "started\n"
    print("PASS verified cold boot unblocks retirement without relaunching or claiming final hook success")


def prepare():
    preflight()
    provision()
    upgrade()
    rotate()
    shadow = "/home/alice/parcela"
    fixture.run("alice", "cp", OLDER, shadow)
    for action in ("doctor", "__agent"):
        assert "run the installed" in fixture.run("alice", shadow, action, success=False)
    print("PASS old user-owned copy refused as both CLI and account agent")
    fixture.TRUST = ssl.create_default_context(cafile=ROOT)
    saved = {"boot": BOOT.read_text(), "policy": POLICY.read_text(), "root": ROOT.read_text()}
    for login in fixture.USERS:
        project = fixture.home(login)
        fixture.run(login, "mkdir", "-m", "700", str(project))
        fixture.run(login, "sh", "-c", 'printf "%s" "$1" >"$2"', "sh",
                    fixture.MANIFEST, str(project / "parcela.yaml"))
        value = fixture.cli(login, "up")
        fixture.check_app(login, value)
        origin, headers = fixture.dashboard(login)
        saved[login] = {"workspace": value["workspace"], "url": value["endpoints"][0]["url"],
                        "run": value["run"], "dashboard": origin, "headers": headers}
    saved["final"] = interrupt_teardown(saved["alice"]["dashboard"], saved["alice"]["headers"])
    saved["stop"] = strand_stop()
    SAVED.write_text(json.dumps(saved))
    dirty_registry()
    print("PASS both accounts left running with authenticated dashboards before power-off")


def revocation(user):
    account = gates(user["id"])
    name = grp.getgrgid(user["proof_gid"]).gr_name
    return [*removed(account[0] / "proof", *account),
            ("group " + name, lambda: name + ":" not in Path("/etc/group").read_text())]


DISABLE = ("install", "--disable", "bob")
DISABLE_START = [stage("claiming"), *created(FENCE), stage("provisioning")]


def begin_disable():
    old = accounts(json.loads(POLICY.read_text()))
    group = grp.getgrgid(old["bob"]["proof_gid"]).gr_name
    disable = DISABLE
    subprocess.run(["gpasswd", "-a", "observer", group], check=True)
    try:
        refused(disable, "reassigned enrollment group")
        refused(("uninstall",), "reassigned enrollment group")
    finally:
        subprocess.run(["gpasswd", "-d", "observer", group], check=True)
    print("PASS reassigned enrollment group stops both disable and uninstall before changes")
    gate = gates(old["bob"]["id"])[0]
    fixture.run("bob", "touch", str(gate / "state" / "retained"))
    retired = STATE / "retired" / old["bob"]["id"]
    retired.parent.mkdir(mode=0o700)
    retired.mkdir(mode=0o700)
    refused(disable, "retirement destination already occupied")
    refused(("uninstall",), "retirement destination already occupied")
    retired.rmdir()
    # Linux rejects rename across two mounts of the same device and
    # rename of a mount point. Both must fail before mutation.
    for mountpoint in [gate, retired.parent]:
        subprocess.run(["mount", "--bind", mountpoint, mountpoint], check=True)
        try:
            refused(disable, "mount boundary")
            refused(("uninstall",), "mount boundary")
        finally:
            subprocess.run(["umount", mountpoint], check=True)
    print("PASS same-device bind mounts refused before service or account changes")
    retired.parent.rmdir()
    assert (gate / "proof").is_file()
    cuts(disable, DISABLE_START)


def resume(args, paths):
    assert json.loads(RECEIPT.read_text())["boot"] != BOOT.read_text().strip()
    assert all(p.is_dir() for p in paths)
    before = snapshot()
    plan = admin(*args, "--plan")
    assert plan["resuming"] and snapshot() == before
    assert set(map(str, paths)) <= {m["source"] for m in plan["retirements"] if m["state"] == "pending"}
    print("PASS read-only plan after reboot recognized new runtime directories for", " ".join(args))


def reenroll():
    old = accounts(json.loads(POLICY.read_text()))
    gate = gates(old["bob"]["id"])[0]
    retired = STATE / "retired" / old["bob"]["id"]
    disable = DISABLE
    resume(disable, [gates(old["bob"]["id"])[2]])
    first = [stage("ready"),
             replaced(TMPFILES), replaced(POLICY), *removed(gate / "proof"),
             *created(STATE / "retired"), *removed(gate)]
    cuts(disable, first)
    # Replace the moved directory with one of the same owner, mode and
    # group. A retry must recognize only the original directory.
    original = retired.with_suffix(".saved")
    saved = retired.stat()
    retired.rename(original)
    retired.mkdir()
    os.chown(retired, saved.st_uid, saved.st_gid)
    retired.chmod(saved.st_mode & 0o7777)
    refused(disable, "retirement directory changed")
    retired.rmdir()
    original.rename(retired)
    print("PASS occupied archive and substituted retired account directory refused without mutation")
    rest = [*revocation(old["bob"])[2:], stage("applied"), *removed(FENCE)]
    cuts(disable, rest)
    finish(disable)
    receipt = json.loads(RECEIPT.read_text())
    assert receipt["boot"] == BOOT.read_text().strip() and old["bob"]["proof_gid"] in receipt["retired_groups"]
    assert "account_disabled" in fixture.cli("bob", "doctor", success=False)["error"]
    replace = ("install", "--reenroll", "bob")
    start = [stage("claiming"), *created(FENCE), stage("provisioning")]
    cuts(replace, start)
    new = accounts(pending()["next"]["machine"])
    assert old["alice"] == new["alice"]
    assert all(old["bob"][field] != new["bob"][field] for field in ("id", "proof_gid", "proof_sha256"))
    root, approvals, runtime = gates(new["bob"]["id"])
    name = "parcela-" + new["bob"]["id"].replace("-", "")[:20]
    second = [("replacement group", lambda: name + ":" in Path("/etc/group").read_text()),
              *created(root, root / "state", approvals, runtime, root / "proof"), stage("ready"),
              replaced(TMPFILES), replaced(POLICY), stage("applied"), *removed(FENCE)]
    cuts(replace, second)
    finish(replace)
    assert (retired / "state" / "retained").is_file() and not (root / "state" / "retained").exists()
    assert fixture.cli("bob", "doctor")["enrollment"] == new["bob"]["id"]
    assert fixture.cli("alice", "doctor")["enrollment"] == old["alice"]["id"]
    print(f"PASS Bob's disable and fresh enrollment recovered after {len(DISABLE_START + first + rest + start + second) + 2} writes")


def uninstall():
    prior = json.loads(RECEIPT.read_text())["installed"]
    users = prior["machine"]["accounts"]
    backup = ROOT.parent / "anchors" / (prior["fingerprint"] + ".crt")
    resume(("uninstall",), [RUNTIME / "issuer", RUNTIME / "edge", *(gates(a["id"])[2] for a in users)])
    sequence = [*created(backup),
                *removed(*ENABLED, LINK, POLICY, EDGE, SOCKET, ISSUER, TMPFILES)]
    for user in users:
        sequence.extend(revocation(user))
    sequence.extend([*removed(RUNTIME / "issuer", RUNTIME / "edge", STATE / "edge",
                              SIGNER, KEY, ROOT, BINARY), stage("applied"), *removed(FENCE)])
    cuts(("uninstall",), sequence)
    finish(("uninstall",))
    with listener("127.0.0.1", fixture.PORT), listener("::1", fixture.PORT):
        for user in users:
            assert (STATE / "retired" / user["id"] / "state").is_dir()
            assert (fixture.home(user["login"]) / "parcela.yaml").read_text() == fixture.MANIFEST
    print(f"PASS uninstall recovered after {len(sequence) + 2} writes and released both loopback sockets")
    assert admin(*ENROLL, "--port", str(fixture.PORT))["changed"]
    machine = json.loads(POLICY.read_text())
    assert machine["id"] != prior["machine"]["id"] and ROOT.read_bytes() != backup.read_bytes()
    assert {a["id"] for a in users}.isdisjoint(a["id"] for a in machine["accounts"])
    assert admin("uninstall")["changed"]
    print("PASS fresh installation replaced both enrollments, installation ID and root")


def stopped_port_change():
    stopped = fixture.cli("alice", "status")
    workspace = stopped["workspace"]
    (endpoint,) = stopped["endpoints"]
    hostname = endpoint["hostname"]
    assert endpoint["url"] == f"https://{hostname}:{fixture.PORT}"
    launch = Path(stopped["environment_file"]).with_name("run.json")
    original = launch.read_bytes()
    for port in (443, fixture.PORT):
        assert admin("install", "--port", str(port))["changed"]
        # A port change retires the old on-demand agent at its next heartbeat.
        fixture.poll(lambda: fixture.cli("alice", "doctor")["agent"] == "not_running")
        url = f"https://{hostname}" + ("" if port == 443 else f":{port}")
        fixture.poll(lambda: fixture.request(url, status=503))
        current = fixture.cli("alice", "-w", workspace, "status")
        origin, headers = fixture.dashboard("alice")
        state = json.loads(fixture.request(origin, "/api/state", headers=headers)[1])
        assert state["health"]["port"] == port
        for row in (current, next(w for w in state["workspaces"] if w["workspace"] == workspace)):
            assert row["run"] == stopped["run"] and not row["active"] and row["state"] == "stopped"
            (ep,) = row["endpoints"]
            assert ep["route"] == "stopped" and ep["url"] == url, (ep["url"], url)
        assert fixture.reservations(origin, headers)[workspace] == [hostname]
        review = f"/api/workspaces/{workspace}/retirement"
        assert json.loads(fixture.request(origin, review, headers=headers)[1])["local_urls"] == [url]
        fixture.request(url, status=503, ipv6=True)
        assert launch.read_bytes() == original
    restored = fixture.cli("alice", "up")
    assert restored["workspace"] == workspace and restored["run"] != stopped["run"]
    assert restored["endpoints"][0]["url"] == endpoint["url"]
    fixture.check_app("alice", restored)
    fixture.cli("alice", "down", "--if-run", restored["run"])
    print("PASS stopped app kept its name and launch record across both HTTPS port changes")


def reboot():
    saved = json.loads(SAVED.read_text())
    assert saved["boot"] != BOOT.read_text()
    check_image(STAGE, json.loads(RECEIPT.read_text())["installed"])
    assert saved["policy"] == POLICY.read_text() and saved["root"] == ROOT.read_text()
    fixture.TRUST = ssl.create_default_context(cafile=ROOT)
    for unit in ("parcela-issuer", "parcela-edge", "parcela-https.socket"):
        subprocess.run(["systemctl", "is-active", "--quiet", unit], check=True)
    for login in fixture.USERS:
        old = saved[login]
        fixture.poll(lambda: fixture.request(old["url"], status=503))
        fixture.poll(lambda: fixture.request(old["dashboard"], "/api/state", status=503, headers=old["headers"]))
        doctor = fixture.cli(login, "doctor")
        assert doctor["edge"] == "reachable" and doctor["agent"] == "not_running", doctor
        uid = pwd.getpwnam(login).pw_uid
        assert not any(p.stat().st_uid == uid for p in Path("/proc").glob("[0-9]*"))
    assert not list(Path("/run/systemd/sessions").glob("[0-9]*"))
    assert not REGISTRY.with_suffix(".sqlite3-journal").exists()
    print("PASS edge recovered a spilled, uncommitted SQLite transaction after a killed writer")
    assert json.loads(Path(saved["final"]["record"]).read_text())["phase"] == "uncertain"
    print("PASS cold boot without login restores HTTPS and leaves accounts and projects stopped")
    for login in fixture.USERS:
        old = saved[login]
        fixture.poll(lambda: not fixture.cli(login, "status")["active"])
        origin, _ = fixture.dashboard(login)
        assert origin == old["dashboard"]
        fixture.request(origin, "/api/state", status=401, headers=old["headers"])
        value = fixture.cli(login, "up")
        assert value["run"] != old["run"] and value["workspace"] == old["workspace"]
        assert value["endpoints"][0]["url"] == old["url"]
        fixture.check_app(login, value, ipv6=True)
        fixture.cli(login, "down", "--if-run", value["run"])
    print("PASS cold boot drops both sessions and runs while retaining workspace, URL, CA and setup state")
    retire_teardown(saved["final"]["workspace"])
    release_previous_stop(saved["stop"])
    print("PASS owner released only the previous boot's failed stop without replaying its command")
    stopped_port_change()
    begin_disable()


def disable():
    reenroll()
    interrupt([STAGE, "uninstall"], "uninstall fence", FENCE.exists)
    assert not pending()
    before = snapshot()
    assert admin("uninstall", "--plan")["resuming"] and snapshot() == before
    cuts(("uninstall",), [stage("ready")])


if __name__ == "__main__":
    if (not __debug__ or os.geteuid() or Path(__file__) != Path("/native-lifecycle.py")
            or "parcelavm" not in Path("/proc/cmdline").read_text().split()):
        raise SystemExit(2)
    phase = Path("/sys/block/vda/serial").read_text().strip()
    with incumbent(), listener("127.0.0.1", 80):
        {"lifecycle-install": prepare, "lifecycle-reboot": reboot,
         "lifecycle-disable": disable, "lifecycle-uninstall": uninstall}[phase]()
