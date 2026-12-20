"""N1 observer. The CLI, daemons and compiled HTTP service cannot execute this interpreter."""
import hashlib
import json
import os
import shutil
from pathlib import Path
import pwd
import socket
import ssl
import subprocess
import sys

import native_accounts as guest


STAGE = Path("/opt/parcela/staging")
EXE = Path("/opt/parcela/bin/parcela")
LINK = Path("/usr/local/bin/parcela")
CA = Path("/etc/parcela/root.crt")
POLICY = Path("/root/policy.yaml")
PROJECT = guest.home("alice")
PACKETS = Path("/sys/class/net/dummy0/statistics/tx_packets")
if Path("/usr/sbin/update-ca-certificates").is_file():
    BUNDLE = Path("/etc/ssl/certs/ca-certificates.crt")
    ANCHORS = Path("/usr/local/share/ca-certificates")
else:
    BUNDLE = Path("/etc/ca-certificates/extracted/tls-ca-bundle.pem")
    ANCHORS = Path("/etc/ca-certificates/trust-source/anchors")
INSTALL = ("install", "--policy", POLICY)


def check_counter():
    for family, target in [(socket.AF_INET, "198.51.100.1"), (socket.AF_INET6, "2001:db8:1::1")]:
        before = int(PACKETS.read_text())
        with socket.socket(family, socket.SOCK_STREAM) as probe:
            probe.settimeout(0.1)
            assert probe.connect_ex((target, 443)) != 0
        assert int(PACKETS.read_text()) > before, target
    before = int(PACKETS.read_text())
    try:
        socket.getaddrinfo("parcela-probe.example.", 443)
    except socket.gaierror:
        pass
    assert int(PACKETS.read_text()) > before, "DNS probe missed"
    return int(PACKETS.read_text())


def admin(*args, failure=None):
    result = subprocess.run(args, capture_output=True, timeout=40, text=True)
    if failure:
        assert result.returncode and failure in result.stderr, result.stderr
        return
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    if args[0] != STAGE / "previous":  # Earlier IPC v2 builds omitted this field.
        assert report["pending_stage"] is None
    return report


def roles():
    pids = []
    for role in ("parcela-issuer", "parcela-edge"):
        pid = int(subprocess.check_output(["systemctl", "show", "-P", "MainPID", role]))
        proc = Path("/proc", str(pid))
        assert pid > 1 and proc.stat().st_uid == pwd.getpwnam(role).pw_uid
        assert (proc / "exe").samefile(EXE)
        pids.append(pid)
    assert pids[0] != pids[1]
    return pids


def installed(binary):
    report = admin(binary, *INSTALL)
    assert report["changed"] and report["audiences"] == ["loopback"]
    assert LINK.readlink() == EXE and EXE.stat().st_uid == 0 and EXE.stat().st_mode & 0o7777 == 0o755
    assert EXE.read_bytes() == binary.read_bytes()
    assert report["sha256"] == hashlib.sha256(EXE.read_bytes()).hexdigest()
    listeners = subprocess.check_output(["/root/listeners", "-H", "-ltn", "sport = :32443"], text=True)
    assert sorted(line.split()[3] for line in listeners.splitlines()) == ["127.0.0.1:32443", "[::1]:32443"]
    roles()
    exported = guest.run("alice", "parcela", "trust", "--export")
    assert exported == CA.read_text()
    guest.TRUST = ssl.create_default_context(cadata=exported)
    return report


def remove():
    assert admin(LINK, "uninstall")["changed"]
    assert not LINK.is_symlink() and not EXE.exists() and not CA.exists()
    assert not subprocess.check_output(["/root/listeners", "-H", "-ltn", "sport = :32443"])
    assert not admin(STAGE / "parcela", "uninstall")["changed"]
    assert (PROJECT / "parcela.yaml").exists() and (PROJECT / "setup-count").exists()


def prepare(project):
    init = ("parcela", "--json", "-C", project, "init", "--command",
            "echo core fixture; exec /opt/parcela/staging/fixture")
    preview = json.loads(guest.run("alice", *init))
    assert not preview["written"] and not (project / "parcela.yaml").exists()
    assert json.loads(guest.run("alice", *init, "--write"))["written"]
    hook = """hooks:
  setup:
    command: 'echo "$PARCELA_DATA_DIR" >> setup-count; echo kept > "$PARCELA_DATA_DIR/marker"'
"""
    guest.run("alice", "sh", "-c", 'printf "%s" "$1" >> "$2"', "sh", hook, project / "parcela.yaml")


def marker(project):
    data, = (project / "setup-count").read_text().splitlines()
    path = Path(data) / "marker"
    assert path.read_text() == "kept\n"
    return path


def check_retired(project, original):
    # The installer moves the whole ownership boundary, including data, on
    # revocation. Verify both the contents and the loss of developer access.
    data, = (project / "setup-count").read_text().splitlines()
    assert Path(data) / "marker" == original and not original.exists()
    retired = Path("/var/lib/parcela/retired") / original.relative_to("/var/lib/parcela/accounts")
    assert retired.read_text() == "kept\n"
    guest.run("alice", "cat", retired, success=False)


def start(project=PROJECT):
    run = json.loads(guest.run("alice", "parcela", "--json", "-C", project, "up"))
    assert run["active"] and run["ready"] and not run["shares"]
    workspace = ("-w", run["workspace"])
    assert guest.cli("alice", *workspace, "status", "--wait")["run"] == run["run"]
    assert guest.cli("alice", "doctor")["agent"] == "reachable"
    assert "core fixture" in guest.cli("alice", *workspace, "logs", "web")["web"]
    uid = pwd.getpwnam("alice").pw_uid
    for pid in (run["agent_pid"], run["owner_pid"]):
        proc = Path("/proc", str(pid))
        assert proc.stat().st_uid == uid and (proc / "exe").samefile(EXE)
    endpoint, = run["endpoints"]
    assert endpoint["route"] == "published" and endpoint["transport"] == "loopback"
    origin = endpoint["url"]
    _, body = guest.request(origin)
    assert guest.request(origin, ipv6=True)[1] == body
    pid = int(body.split(b"pid=")[1])
    assert body == f"uid={uid} pid={pid}".encode()
    assert Path("/proc", str(pid), "exe").samefile(STAGE / "fixture")
    return run, origin, pid


def stop(run, origin, pid):
    workspace = ("-w", run["workspace"])
    assert guest.cli("alice", *workspace, "down", "--if-run", run["run"])["state"] == "stopped"
    guest.poll(lambda: not guest.cli("alice", *workspace, "status")["active"])
    assert not Path("/proc", str(pid)).exists()
    assert not subprocess.check_output(["/root/listeners", "-H", "-ltn", "sport >= :38300 and sport <= :38331"])
    guest.request(origin, status=503)


def snapshot(paths):
    # Access time can advance when a no-op preflight reads a managed file.
    result = {}
    for path in paths:
        stat = path.lstat()
        result[path] = (stat.st_ino, stat.st_mtime_ns, stat.st_ctime_ns)
    return result


def exercise():
    candidate = STAGE / "parcela"
    previous = STAGE / "previous"
    POLICY.write_text("""schema: 1
local: {port: 32443}
backend: {first: 38300, last: 38331}
accounts: [{login: alice}]
""")
    before = check_counter()
    store = BUNDLE.read_bytes()
    for path, reason in [(Path("/usr/bin/parcela"), "would shadow"), (LINK, "unrecognized link")]:
        assert not path.exists() and not path.is_symlink()
        path.write_text("#!/bin/sh\nexit 44\n")
        path.chmod(0o755)
        os.chown(path, pwd.getpwnam("alice").pw_uid, -1)
        admin(candidate, *INSTALL, failure=reason)
        assert path.read_text() == "#!/bin/sh\nexit 44\n"
        path.unlink()
    preview = admin(candidate, *INSTALL, "--plan")
    assert preview["changed"] and preview == admin(candidate, *INSTALL, "--plan")
    account, = preview["accounts"]
    assert account["fresh"]
    assert all("<new-enrollment>" in account[field] for field in ("state", "runtime"))
    assert not EXE.exists() and not CA.parent.exists() and not Path("/var/lib/parcela").exists()
    print("PASS shadow copies preserved and fresh plan made no installation")

    first = installed(candidate)
    actual, = first["accounts"]
    enrolled, = admin(candidate, *INSTALL, "--plan")["accounts"]
    for field in ("state", "runtime"):
        assert "<new-enrollment>" not in actual[field] and Path(actual[field]).is_dir()
        assert account[field].replace("<new-enrollment>", Path(actual["runtime"]).name) == actual[field]
        assert enrolled[field] == actual[field]
    pids = roles()
    files = [EXE, CA, Path("/var/lib/parcela/installation.json"), *map(Path, first["files"])]
    stats = snapshot(files)
    assert not admin(LINK, *INSTALL)["changed"]
    assert pids == roles()
    assert stats == snapshot(files)
    guest.run("alice", "mkdir", PROJECT)
    # A developer can shadow the managed CLI in their own shell. The copied
    # candidate must still refuse to run as the installation.
    copy = PROJECT.parent / "parcela"
    guest.run("alice", "cp", EXE, copy)
    assert "run the installed" in guest.run("alice", copy, "doctor", success=False)
    guest.run("alice", "unlink", copy)
    assert Path(shutil.which("parcela")) == LINK
    doctor = guest.cli("alice", "doctor")
    assert doctor["edge"] == "reachable" and doctor["agent"] == "not_running"
    assert doctor["trust"]["system_trusted"] is False
    assert doctor["trust"]["sha256"] == first["trust"]["fingerprint"]
    print("PASS managed release, role owners, unchanged policy rerun and untrusted exported CA")

    prepare(PROJECT)
    manifest_before = (PROJECT / "parcela.yaml").read_bytes()
    review = guest.cli("alice", "init")
    assert review["path"] == str(PROJECT / "parcela.yaml") and review["written"] is False
    assert "yaml" not in review and review["plan"]["default_service"] == "web"
    assert review["plan"]["hooks"][0]["name"] == "setup"
    text = guest.run("alice", "parcela", "-C", PROJECT, "init")
    assert "GET / returns 2xx" in text and "once for fresh data" in text and "parcela init --inputs" in text
    guest.cli("alice", "init", "--write", "--command", "false", success=False)
    assert (PROJECT / "parcela.yaml").read_bytes() == manifest_before
    assert not (PROJECT / "setup-count").exists()
    assert guest.cli("alice", "doctor")["agent"] == "not_running"
    run, origin, pid = start()
    dashboard, headers = guest.dashboard("alice")
    assert dashboard != origin
    for resource in ["/app.js", "/style.css", "/icon.svg"]:
        assert guest.request(dashboard, resource, headers=headers)[1]
    print("PASS non-VCS init, setup, up, logs, status, two-family verified TLS and authenticated dashboard")
    moved = PROJECT.with_name("missing")
    guest.run("alice", "mv", PROJECT, moved)
    assert guest.cli("alice", "-w", run["workspace"], "status")["run"] == run["run"]
    stop(run, origin, pid)
    guest.run("alice", "mv", moved, PROJECT)
    print("PASS status and generation-checked stop by ID with the checkout missing")
    subprocess.run(["systemctl", "restart", "parcela-issuer", "parcela-edge"], check=True)
    guest.poll(lambda: guest.cli("alice", "doctor")["edge"] == "reachable")
    assert all(old != new for old, new in zip(pids, roles()))
    again, same, new_pid = start()
    assert again["run"] != run["run"] and same == origin and new_pid != pid
    stop(again, same, new_pid)
    saved = marker(PROJECT)
    uid = pwd.getpwnam("alice").pw_uid
    for root in (PROJECT.parent, Path(first["accounts"][0]["state"])):
        assert all(path.lstat().st_uid == uid for path in root.rglob("*"))
    remove()
    print("PASS service and app restarts kept the origin, setup ran once, no root-owned user files or stale listeners")

    prior = installed(previous)
    assert first["trust"]["fingerprint"] != prior["trust"]["fingerprint"]
    # Use a fresh checkout for the upgrade. A new installation must never
    # adopt a retired workspace's data or silently run its setup again.
    fresh = PROJECT.with_name("upgrade")
    guest.run("alice", "mkdir", fresh)
    prepare(fresh)
    run, other, pid = start(fresh)
    assert other != origin
    data = marker(fresh)
    assert data != saved
    stop(run, other, pid)
    upgraded = installed(candidate)
    assert upgraded["trust"]["fingerprint"] == prior["trust"]["fingerprint"]
    again, same, new_pid = start(fresh)
    assert same == other and again["agent_pid"] != run["agent_pid"]
    assert again["workspace"] == run["workspace"] and again["run"] != run["run"]
    stop(again, same, new_pid)
    assert guest.cli("alice", "up", success=False)["error"].startswith("retained_data:")
    remove()
    check_retired(PROJECT, saved)
    check_retired(fresh, data)
    print("PASS reinstall retained data, upgrade kept CA and origin, old checkout did not rerun setup")
    assert BUNDLE.read_bytes() == store
    assert not list(ANCHORS.glob("parcela-*"))
    after = int(PACKETS.read_text())
    assert after == before, (before, after)
    print(f"PASS unchanged system trust and zero dummy-interface packets after {before} calibration packets")


if __name__ == "__main__":
    if not (__debug__ and os.geteuid() == 0 and Path(sys.executable) == Path("/root/observer")
            and "parcelavm" in Path("/proc/cmdline").read_text().split()
            and os.environ.get("PARCELA_NO_TRUST") == "1"):
        sys.exit("Run this test only inside check-native-core-vm")
    print("GUEST observer", sys.version.split()[0], ssl.OPENSSL_VERSION)
    exercise()
