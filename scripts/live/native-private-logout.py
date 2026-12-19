"""Two boots with a failing and a lost device logout in the isolated guest."""
import fcntl
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import time

from accounts import cli, home, poll
from device import APPROVED, CURRENT, SAVED, STAGE, ZONE, diagnosis, edge_file, enroll, leaf, marker, prepare, provision

ROOT = Path("/var/lib/parcela")
JOURNAL = ROOT / "installation.json"
FENCE = ROOT / "prepare-fence.json"
RECORD = ROOT / "edge/tsnet/parcela-device.json"
CONFIRM = "--confirm-removed-device"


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


def pending(name):
    receipt = state()["tailnet_enrollment"]
    assert receipt["name"] == name and receipt["removal"] == "pending"
    assert FENCE.exists() and json.loads(FENCE.read_bytes())["scope"] == "uninstall"
    assert state()["pending"]["next"] is None and Path(CURRENT).is_file()


def first():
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
    blocked = marker("fail-logout")
    remove(error="logout of " + name + " was not confirmed")
    pending(name)
    assert RECORD.read_bytes() == before[1]
    blocked.unlink()
    remove(CONFIRM, name + "x", error="confirmation does not match")
    assert remove("--plan")["tailnet"]["logout"] == "pending"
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
    assert archive.is_dir() and not (archive / "tsnet" / RECORD.name).exists()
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
    assert not RECORD.exists()
    remove(error="was not confirmed")
    remove(CONFIRM, name, error="confirmation does not match")
    print("PASS disabled device logout with a lost reply remains unconfirmed even after retry")
    assert remove("--plan", CONFIRM, new["name"])["tailnet"]["logout"] == "operator_confirmed"
    pending(new["name"])
    completed(remove(CONFIRM, new["name"]), installation, False)
    print("PASS operator attestation is bound to the new device and reported separately from SDK logout")


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    {"device-install": first, "device-reboot": second}[serial]()
