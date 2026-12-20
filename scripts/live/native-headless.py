"""Headless availability only, driven by check-native-lifecycle-vm --headless."""
import json
import os
from pathlib import Path
import pwd
import shutil
import signal
import ssl
import subprocess

import accounts as fixture
from faults import interrupt
from lifecycle import (BOOT, EDGE, ENABLED, ENROLL, FENCE, ISSUER, LINK, OLDER, POLICY,
                       ROOT, SAVED, SOCKET, STAGE, TMPFILES, UNITS, accounts, admin,
                       gates, pending, refused, snapshot)

REQUEST = Path("/etc/headless.yaml")
APPLY = ("install", "--policy", REQUEST)


def policy(**fields):
    REQUEST.write_text(json.dumps({"schema": 1, "accounts": [fields]}))
    return APPLY


def enrolled(login):
    return accounts(json.loads(POLICY.read_text()))[login]


def unit(login):
    return UNITS / f"parcela-agent-{pwd.getpwnam(login).pw_uid}.service"


def link(login):
    return UNITS / "multi-user.target.wants" / unit(login).name


def systemd(*args):
    return subprocess.check_output(["systemctl", *args], timeout=20, text=True).strip()


def main_pid(login):
    return int(systemd("show", "-P", "MainPID", unit(login).name))


def boot_change(login, action):
    return {"service": unit(login).name, "action": action,
            "unit": str(unit(login)), "link": str(link(login))}


def boot_plan(login, action, *args, artifact=STAGE):
    def state():
        return (snapshot(), main_pid(login), unit(login).lstat().st_ctime_ns,
                link(login).lstat().st_ctime_ns)

    before = state()
    report = admin(*args, "--plan", artifact=artifact)
    assert report["changed"] and report["boot_changes"] == [boot_change(login, action)]
    assert state() == before
    return report


def processes(login):
    uid = pwd.getpwnam(login).pw_uid
    result = set()
    for process in Path("/proc").glob("[0-9]*"):
        try:
            if process.stat().st_uid == uid:
                result.add(int(process.name))
        except FileNotFoundError:
            pass
    return result


def idle_agent(login):
    """Read kernel evidence before making the first call as this login."""
    a = enrolled(login)
    assert a["enabled"] and a["headless"] and not a.get("allow_lan")
    assert link(login).readlink() == unit(login)
    assert systemd("is-enabled", unit(login).name) == "enabled"
    assert systemd("is-active", unit(login).name) == "active"
    pid = main_pid(login)
    assert pid > 1 and processes(login) == {pid}
    root = Path("/proc", str(pid))
    assert (root / "cmdline").read_bytes().split(b"\0") == [
        b"/opt/parcela/bin/parcela", b"__agent", b"--boot", a["id"].encode(), b""]
    status = (root / "status").read_text()
    assert "PPid:\t1\n" in status and "NoNewPrivs:\t1\n" in status
    assert "CapEff:\t0000000000000000\n" in status
    assert (root / "stat").read_text().split()[6] == "0"
    assert (root / "fd/0").readlink() == Path("/dev/null")
    env = (root / "environ").read_bytes().split(b"\0")
    assert not {v.split(b"=")[0] for v in env} & {
        b"DISPLAY", b"WAYLAND_DISPLAY", b"SSH_AUTH_SOCK", b"SSH_TTY",
        b"DBUS_SESSION_BUS_ADDRESS", b"XDG_RUNTIME_DIR", b"BASH_ENV", b"ENV"}
    for table in ["tcp", "tcp6", "udp", "udp6"]:
        for row in Path("/proc/net", table).read_text().splitlines()[1:]:
            assert int(row.split()[7]) != a["uid"], (table, row)
    assert not (fixture.home(login).parent / "profile-ran").exists()
    assert not list(Path("/run/systemd/sessions").glob("[0-9]*"))
    return pid


def diagnosis(login):
    return json.loads(fixture.run(login, "parcela", "--json", "doctor"))


def check_linked(login):
    doctor = diagnosis(login)
    assert doctor["headless"] and doctor["agent"] == "reachable" and doctor["agent_connected"]
    assert doctor["ready"] and not doctor["capabilities"]["remote_dashboard"]
    assert not doctor["capabilities"]["sharing"]


def blocked_before_enabling():
    policy(login="alice", headless=True)
    before = snapshot()
    # Only the installer child sees the missing unified hierarchy. Keep
    # systemd, the live services and the rest of the VM on their real mounts.
    for flags in (("--plan",), ()):
        result = subprocess.run([
            "unshare", "--mount", "--propagation", "private", "--", "sh", "-ec",
            'mount -t tmpfs tmpfs /sys/fs/cgroup; exec "$@"', "check", STAGE, *APPLY, *flags,
        ], capture_output=True, text=True, timeout=32)
        assert result.returncode and "require unified cgroup v2" in result.stderr, result.stderr
        assert snapshot() == before
    print("PASS headless opt-in requires cgroup v2 at plan and apply before any change")
    path = unit("alice")
    path.write_text("[Service]\nExecStart=/bin/false\n")
    refused(APPLY, "unrecognized file")
    assert path.read_text().endswith("=/bin/false\n")
    path.unlink()
    link("alice").symlink_to(path)
    refused(APPLY, "is not owned")
    link("alice").unlink()
    override = UNITS / "parcela-agent-.service.d"
    override.mkdir()
    (override / "user.conf").write_text("[Service]\nUser=root\n")
    refused(APPLY, "unexpected systemd override")
    (override / "user.conf").unlink()
    override.rmdir()
    print("PASS foreign fragment, unowned enablement and inherited override refused before changes")


def install():
    upgrade = Path(OLDER).exists()
    admin(*ENROLL, "--port", str(fixture.PORT), artifact=OLDER if upgrade else STAGE)
    fixture.TRUST = ssl.create_default_context(cafile=ROOT)
    assert not unit("alice").exists() and not unit("bob").exists()
    assert not processes("alice") and not processes("bob")
    blocked_before_enabling()
    for login in fixture.USERS:
        project = fixture.home(login)
        fixture.run(login, "mkdir", "-m", "700", project)
        fixture.run(login, "sh", "-c", 'printf "%s" "$1" >"$2"', "sh",
                    fixture.MANIFEST, project / "parcela.yaml")
        for profile in [".profile", ".bash_profile", ".bashrc"]:
            fixture.run(login, "sh", "-c", 'echo "touch /home/$USER/profile-ran" >"$1"',
                        "sh", project.parent / profile)
    assert json.loads(fixture.run("alice", "parcela", "--json", "status")) == []
    assert processes("alice")
    before = enrolled("alice")
    if upgrade:
        anchor = ROOT.read_bytes()
        prior = fixture.cli("alice", "up")
        fixture.check_app("alice", prior)
        old_origin, session = fixture.dashboard("alice")
        refused(APPLY, "stop all affected runs")
        fixture.cli("alice", "down", "--if-run", prior["run"])
    report = admin(*APPLY, "--plan")
    assert report["changed"] and not unit("alice").exists()
    assert report["boot_changes"] == []
    assert unit("alice").name in report["services"] and str(link("alice")) in report["files"]
    assert report["audiences"] == ["loopback"]
    admin(*APPLY)
    assert not admin(*APPLY)["changed"]
    assert enrolled("alice")["id"] == before["id"]
    pid = idle_agent("alice")
    check_linked("alice")
    assert not processes("bob")
    if upgrade:
        assert ROOT.read_bytes() == anchor
        fixture.request(old_origin, "/api/state", status=401, headers=session)
        plan = admin("--json", "install", "--plan", "--enroll-tailnet",
                     artifact="/opt/parcela/bin/parcela")
        assert plan["action"] == "one-use-enrollment" and plan["plan"] and plan["device"] is None
    assert "requires_system_service" in fixture.run(
        "alice", "parcela", "__agent", "--boot", before["id"], success=False)
    assert "startup_mode_changed" in fixture.run(
        "bob", "parcela", "__agent", "--boot", before["id"], success=False)
    assert "Permission denied" in fixture.run("bob", "python", "-c",
        "import socket,sys;socket.socket(socket.AF_UNIX).connect(sys.argv[1])",
        gates(before["id"])[2] / "cli.sock", success=False)
    print("PASS on-demand handoff, systemd identity, private IPC and no desktop, TCP or UDP access at boot")

    saved = {"boot": BOOT.read_text(), "root": ROOT.read_text()}
    for login in fixture.USERS:
        value = fixture.cli(login, "up")
        web = fixture.check_app(login, value)
        origin, headers = fixture.dashboard(login)
        if login == "alice" and upgrade:
            assert value["workspace"] == prior["workspace"] and value["run"] != prior["run"]
            assert value["endpoints"][0]["url"] == prior["endpoints"][0]["url"]
            assert origin == old_origin
            print("PASS archive upgrade keeps the CA, app origin, dashboard and setup, expires old sessions and leaves the device unenrolled")
        saved[login] = {"workspace": value["workspace"], "url": value["endpoints"][0]["url"],
                        "run": value["run"], "dashboard": origin, "headers": headers,
                        "owner": value["owner_pid"], "web": web,
                        "services": sorted(s["pid"] for s in value["services"] if s["pid"])}
    refused(policy(login="alice", headless=False), "stop all affected runs")
    admin(*policy(login="alice", streams=64))
    assert main_pid("alice") == pid and diagnosis("alice")["streams"] == 64
    print("PASS live mode changes require idle workspaces and compatible quota edits retain the agent")

    old = saved["alice"]
    os.kill(pid, signal.SIGKILL)
    fixture.poll(lambda: main_pid("alice") not in (0, pid) and diagnosis("alice")["agent_connected"])
    fixture.request(old["dashboard"], "/api/state", status=401, headers=old["headers"])
    value = fixture.cli("alice", "status", "--wait")
    assert value["run"] == old["run"] and value["owner_pid"] == old["owner"]
    assert fixture.check_app("alice", value) == old["web"]
    assert sorted(s["pid"] for s in value["services"] if s["pid"]) == old["services"]
    old["dashboard"], old["headers"] = fixture.dashboard("alice")
    SAVED.write_text(json.dumps(saved))
    SAVED.chmod(0o600)
    print("PASS agent crash expires the session and preserves the live supervisor and service")


def reboot():
    saved = json.loads(SAVED.read_text())
    assert BOOT.read_text() != saved["boot"] and ROOT.read_text() == saved["root"]
    fixture.TRUST = ssl.create_default_context(cafile=ROOT)
    idle_agent("alice")
    assert not processes("bob")
    for login in fixture.USERS:
        old = saved[login]
        fixture.poll(lambda: fixture.request(old["url"], status=503))
        fixture.poll(lambda: fixture.request(old["dashboard"], "/api/state",
                     status=401 if login == "alice" else 503, headers=old["headers"]))
        assert (fixture.home(login) / "setup-count").read_text().splitlines() == [
            str(pwd.getpwnam(login).pw_uid)]
    check_linked("alice")
    assert diagnosis("bob")["agent"] == "not_running" and not processes("bob")
    print("PASS cold boot without login restores only the selected agent and no app, setup, share or session")

    for login in fixture.USERS:
        old = saved[login]
        fixture.poll(lambda: not fixture.cli(login, "status")["active"])
        assert not fixture.cli(login, "status")["shares"]
        origin, _ = fixture.dashboard(login)
        assert origin == old["dashboard"]
        fixture.request(origin, "/api/state", status=401, headers=old["headers"])
    origin, session = fixture.dashboard("alice")
    home = fixture.home("alice").parent
    original_mode = home.stat().st_mode & 0o777
    try:
        home.chmod(0)
        assert diagnosis("alice")["reason"] == "home_unavailable"
        _, body = fixture.request(origin, "/api/state", headers=session)
        state = json.loads(body)
        assert not state["capabilities"]["remote"] and state["health"]["headless"]
        assert any("home directory is unavailable" in s for s in state["health"]["warnings"])
    finally:
        home.chmod(original_mode)
    check_linked("alice")
    value = fixture.cli("alice", "up")
    assert value["run"] != saved["alice"]["run"] and value["workspace"] == saved["alice"]["workspace"]
    fixture.check_app("alice", value)
    fixture.cli("alice", "down", "--if-run", value["run"])
    print("PASS fresh authentication, unavailable-home diagnostics and explicit post-boot start retain setup and identity")

    systemd("stop", unit("alice").name)
    assert diagnosis("alice")["reason"] == "boot_agent_unavailable"
    assert "agent_unavailable" in fixture.run("alice", "parcela", "status", success=False)
    assert not processes("alice")
    assert admin("install", "--plan")["changed"]
    admin("install")
    idle_agent("alice")
    print("PASS CLI cannot take over a missing boot agent and install repairs the stopped service")

    if not Path(OLDER).exists():
        # The archive suite has already upgraded an authentic previous
        # executable. Reserve the synthetic digest change for source builds.
        old = main_pid("alice")
        shutil.copyfile(STAGE, OLDER)
        os.chmod(OLDER, 0o755)
        with open(OLDER, "ab") as f:
            f.write(b"second-headless-image")
        boot_plan("alice", "restart", "install", artifact=OLDER)
        admin("install", artifact=OLDER)
        assert idle_agent("alice") != old
        check_linked("alice")
        admin("install")
        check_linked("alice")
    args = policy(login="alice", headless=False)
    plan = boot_plan("alice", "remove", *args)
    assert admin(*args)["boot_changes"] == plan["boot_changes"]
    assert not unit("alice").exists() and not link("alice").is_symlink() and not processes("alice")
    assert diagnosis("alice")["agent"] == "not_running"
    assert not fixture.cli("alice", "status")["active"]
    admin(*policy(login="alice", headless=True))
    idle_agent("alice")
    print("PASS explicit opt-out, lazy startup and boot reactivation")

    path = unit("alice")
    original = path.read_bytes()
    path.write_bytes(original + b"\n[Service]\nUser=0\n")
    refused(("install", "--disable", "alice"), "unrecognized file")
    refused(("uninstall",), "unrecognized file")
    path.write_bytes(original)
    boot_plan("alice", "remove", "install", "--disable", "alice")
    interrupt([STAGE, "install", "--disable", "alice"], "disable boot link",
              lambda: not link("alice").is_symlink())
    assert pending() and FENCE.exists()
    print("PASS changed unit blocks disable and uninstall before an interrupted authorized disable")


def disable():
    assert not processes("alice") and not processes("bob")
    old = enrolled("alice")
    assert pending() and FENCE.exists() and not link("alice").is_symlink()
    plan = admin("install", "--plan")
    assert plan["resuming"] and plan["boot_changes"] == [boot_change("alice", "remove")]
    assert admin("install")["resuming"] and not pending() and not FENCE.exists()
    assert not enrolled("alice")["enabled"] and not unit("alice").exists()
    assert "account_disabled" in fixture.run("alice", "parcela", "status", success=False)
    print("PASS interrupted disable resumes after another cold boot without starting a stale agent")
    assert admin("install", "--reenroll", "alice")["boot_changes"] == []
    current = enrolled("alice")
    assert old["id"] != current["id"] and not current.get("headless")
    assert not unit("alice").exists() and not processes("alice")
    assert json.loads(fixture.run("alice", "parcela", "--json", "status")) == []
    print("PASS fresh enrollment inherits neither the previous boot policy nor the private catalog")
    args = policy(login="bob", headless=True)
    interrupt([STAGE, *args], "new machine policy", lambda: enrolled("bob").get("headless"))
    assert pending() and FENCE.exists() and link("bob").is_symlink()
    print("PASS interrupted activation persists the new authorized policy and exact enablement link")


def uninstall():
    idle_agent("bob")
    assert not processes("alice")
    check_linked("bob")
    assert pending() and admin("install")["resuming"]
    assert not pending() and not FENCE.exists() and not admin("install")["changed"]
    print("PASS boot recovery with pending activation starts only the newly selected login")
    report = boot_plan("bob", "remove", "uninstall")
    units = (EDGE, ISSUER, SOCKET, unit("bob"))
    assert sorted(report["services"]) == sorted(path.name for path in units)
    paths = (*units, *ENABLED, link("bob"), LINK, POLICY, TMPFILES)
    assert sorted(report["files"]) == sorted(map(str, paths))
    interrupt([STAGE, "uninstall"], "unlink boot service during uninstall",
              lambda: not link("bob").is_symlink())
    assert pending() and FENCE.exists()
    assert admin("uninstall")["resuming"]
    assert not unit("bob").exists() and not link("bob").is_symlink() and not processes("bob")
    assert not admin("uninstall")["changed"]
    print("PASS uninstall stops the service, retires account access and removes its unit and link")


if __name__ == "__main__":
    if (not __debug__ or os.geteuid() or Path(__file__) != Path("/native-headless.py")
            or "parcelavm" not in Path("/proc/cmdline").read_text().split()):
        raise SystemExit(2)
    phase = Path("/sys/block/vda/serial").read_text().strip()
    {"headless-install": install, "headless-reboot": reboot,
     "headless-disable": disable, "headless-uninstall": uninstall}[phase]()
