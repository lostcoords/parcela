"""Two boots with a failing and a lost device logout in the isolated guest."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import socket
import subprocess
import time

from accounts import cli, home, poll
from faults import interrupt
from device import APPROVED, CURRENT, SAVED, STAGE, ZONE, diagnosis, edge_file, enroll, leaf, marker, prepare, provision

ROOT = Path("/var/lib/parcela")
JOURNAL = ROOT / "installation.json"
FENCE = ROOT / "prepare-fence.json"
RECORD = ROOT / "edge/tsnet/parcela-device.json"
CONFIRM = "--confirm-removed-device"
PREVIOUS = Path("/previous-device")
SIGNED_OUT = RECORD.with_name("signed-out")


def state():
    return json.loads(JOURNAL.read_bytes())


def remove(*args, error=None):
    result = subprocess.run([STAGE, "--json", "uninstall", *args], stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, timeout=60)
    if error:
        assert result.returncode and error in result.stderr, (args, result.stderr[:400])
        return
    assert result.returncode == 0, (args, result.stderr[:800])
    return json.loads(result.stdout)


def pending(name, phase="unconfirmed"):
    receipt = state()["tailnet_enrollment"]
    assert receipt["name"] == name and receipt["removal"] == phase
    assert FENCE.exists() and json.loads(FENCE.read_bytes())["scope"] == "uninstall"
    assert state()["pending"]["next"] is None and Path(CURRENT).is_file()


def helper_stopped(parent):
    for entry in Path(f"/proc/{parent}/task").glob("*/children"):
        for child in entry.read_text().split():
            status = Path(f"/proc/{child}/status").read_text()
            if "State:\tT (stopped)" in status:
                return int(child)
    return None


def kill_parent(mode, command, key=None):
    token = marker("pause-" + mode)
    with subprocess.Popen(command, stdin=key or subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as installer:
        try:
            worker = poll(lambda: helper_stopped(installer.pid), seconds=45)
            fd = os.open(ROOT / "edge", os.O_RDONLY | os.O_DIRECTORY)
            try:
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    pass
                else:
                    raise AssertionError("no worker lease")
            finally:
                os.close(fd)
        finally:
            installer.kill()
            assert installer.wait(timeout=6) == -signal.SIGKILL
    poll(lambda: not Path(f"/proc/{worker}").exists())
    token.unlink()
    print("PASS parent death kills paused " + mode + " helper and releases the private lease")


def previous_build():
    if not PREVIOUS.exists():
        return
    backup = Path(STAGE + ".next")
    Path(STAGE).rename(backup)
    shutil.copy2(PREVIOUS, STAGE)
    provision(binary=STAGE)
    enrolled = enroll()
    backup.replace(STAGE)
    before = JOURNAL.read_bytes(), RECORD.read_bytes()
    for args in (("--plan",), ()):
        remove(*args, error="use the matching installed build")
    assert before == (JOURNAL.read_bytes(), RECORD.read_bytes()) and not FENCE.exists()
    assert diagnosis("alice")["edge"] == "reachable"
    provision(binary=STAGE)
    assert state()["tailnet_enrollment"]["device"] == enrolled["device"]
    assert remove()["tailnet"]["logout"] == "logged_out"
    shutil.rmtree(ZONE)
    print("PASS mismatched staged uninstall leaves older installed services intact until explicit upgrade")


def first():
    previous_build()
    host = prepare()
    name = state()["tailnet_enrollment"]["name"]
    before = JOURNAL.read_bytes(), RECORD.read_bytes()
    report = remove("--plan")["tailnet"]
    assert report["logout"] == "pending" and report["name"] == name
    remove(CONFIRM, name, error="try uninstall first")
    cli("alice", "up")
    remove(error="stop all affected runs")
    cli("alice", "down")
    assert before == (JOURNAL.read_bytes(), RECORD.read_bytes()) and not FENCE.exists()
    assert leaf(host)
    print("PASS plan, premature confirmation and a busy workspace cannot log out the device")
    interrupt([STAGE, "uninstall"], "uninstall fence", FENCE.exists)
    assert not state()["pending"] and JOURNAL.read_bytes() == before[0]
    assert remove("--plan")["resuming"]
    poll(lambda: diagnosis("alice")["remote_dashboard"]["reason"] == "private_device_unavailable")
    assert diagnosis("alice")["edge"] == "reachable"
    with socket.socket() as probe:
        assert probe.connect_ex(("127.0.0.1", 36441)) != 0
    assert "maintenance" in cli("alice", "up", success=False)["error"]
    print("PASS removal fence alone withdraws the active device while the edge stays reachable")
    interrupt([STAGE, "uninstall"], "uninstall journal", lambda: state()["pending"] is not None)
    pending(name, "pending")
    remove(CONFIRM, name, error="try uninstall first")
    kill_parent("logout", [STAGE, "uninstall"])
    pending(name)
    assert RECORD.exists() and not SIGNED_OUT.exists()
    blocked = marker("fail-logout")
    remove(error="logout of " + name + " was not confirmed")
    pending(name)
    assert RECORD.read_bytes() == before[1]
    blocked.unlink()
    remove(CONFIRM, name + "x", error="confirmation does not match")
    assert remove("--plan")["tailnet"]["logout"] == "unconfirmed"
    pending(name)
    shutil.copytree(ZONE, SAVED)
    print("PASS failed logout retains the exact receipt, executable, store and withdrawal fence")


def completed(outcome, installation, logged_out):
    assert outcome["changed"]
    if logged_out:
        assert outcome["tailnet"]["logout"] == "logged_out"
    else:
        assert outcome["tailnet"]["logout"] == "operator_confirmed"
        assert "No SDK confirmation" in outcome["tailnet"]["next"]
    assert not state().get("tailnet_enrollment") and not state()["installed"]
    assert not FENCE.exists() and not Path(CURRENT).exists()
    archive = ROOT / "retired" / ("edge-" + installation)
    assert archive.is_dir() and (archive / "tsnet" / RECORD.name).is_file()
    assert (archive / "tsnet" / SIGNED_OUT.name).is_file()
    assert (home("alice") / "parcela.yaml").exists()
    assert not remove()["changed"]


def second():
    shutil.copytree(SAVED, ZONE)
    for path in [ZONE, *ZONE.iterdir()]:
        edge_file(path)
    name = json.loads(APPROVED.read_text())["tailnet"]["name"]
    pending(name)
    installation = state()["installed"]["machine"]["id"]
    # Start the real socket-activated edge even if the distro did not
    # start it at boot. Wait through one full SDK reconnect interval.
    subprocess.run(["systemctl", "start", "parcela-edge.service"], check=True)
    poll(lambda: diagnosis("alice")["edge"] == "reachable")
    assert not diagnosis("alice")["remote_dashboard"]["ready"]
    until = time.monotonic() + 11
    while time.monotonic() < until:
        with socket.socket() as sock:
            assert sock.connect_ex(("127.0.0.1", 36441)) != 0
        time.sleep(0.2)
    fd = os.open(RECORD.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    finally:
        os.close(fd)
    assert RECORD.exists()
    print("PASS interrupted removal prevents a private listener or SDK reopen after a cold boot")
    completed(remove(), installation, True)
    print("PASS an exact retry signs out the pinned device before retirement and keeps project files")

    shutil.rmtree(ZONE)
    provision(binary=STAGE)
    new = enroll()
    installation = state()["installed"]["machine"]["id"]
    assert new["name"] != name
    new.update(names="services", dashboard=["alice"], acknowledge_public_ct=True)
    provision(new)
    provision(False)
    assert state()["tailnet_enrollment"]["name"] == new["name"]
    marker("lose-logout-reply")
    remove(error="logout of " + new["name"] + " was not confirmed")
    pending(new["name"])
    assert RECORD.exists() and SIGNED_OUT.exists()
    remove(error="was not confirmed")
    remove(CONFIRM, name, error="confirmation does not match")
    print("PASS disabled device logout with a lost reply remains unconfirmed even after retry")
    assert remove("--plan", CONFIRM, new["name"])["tailnet"]["logout"] == "operator_confirmed"
    pending(new["name"])
    completed(remove(CONFIRM, new["name"]), installation, False)
    print("PASS operator attestation is bound to the new device and reported separately from SDK logout")
    shutil.rmtree(ZONE)
    provision(binary=STAGE)
    ZONE.mkdir(mode=0o700)
    edge_file(ZONE)
    secret = ("tskey-auth-VMONLY" + secrets.token_hex(16)).encode("ascii")
    digest = ZONE / "auth.sha256"
    digest.write_text(hashlib.sha256(secret).hexdigest())
    edge_file(digest)
    with open("/run/one-use", "w+b") as file:
        os.fchmod(file.fileno(), 0o600)
        file.write(secret + b"\n")
        file.seek(0)
        kill_parent("enroll", [CURRENT, "install", "--enroll-tailnet"], file)
    Path("/run/one-use").unlink()
    assert not RECORD.exists()
    attempt = state()["tailnet_enrollment"]
    assert not attempt["device"] and attempt["name"] != new["name"]
    remove(error="incomplete tailnet enrollment")
    assert remove(CONFIRM, attempt["name"])["tailnet"]["logout"] == "operator_confirmed"
    provision(binary=STAGE)
    assert not state().get("tailnet_enrollment") and not RECORD.parent.exists()
    assert "tailnet" not in remove()
    print("PASS interrupted enrollment never creates a successor store or another device")


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    {"device-install": first, "device-reboot": second}[serial]()
