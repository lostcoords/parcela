"""Trusted guest side of the opt-in, one-device test. Fixed actions only."""
import json
import os
from pathlib import Path
import re
import shutil
import socket
import ssl
import subprocess
import time
import traceback

from accounts import MANIFEST, cli, home
from device import APPROVED, CURRENT, STAGE, Terminal, devices, diagnosis, operator, provision


def send(action, **data):
    payload = json.dumps({"action": action, **data}).encode() + b"\n"
    assert pipe.write(payload) == len(payload)


def wait(action):
    data = json.loads(pipe.readline(8192))
    assert data.pop("action") == action
    return data


def internet():
    # TLS with the signed bootstrap's public roots. No key or HTTP request.
    host = "controlplane.tailscale.com"
    with socket.create_connection((host, 443), timeout=9) as raw:
        with ssl.create_default_context().wrap_socket(raw, server_hostname=host):
            pass
    for ip in ["10.0.2.2", "192.168.1.1", "169.254.169.254", "100.64.0.1"]:
        assert subprocess.run(["ip", "route", "get", ip], capture_output=True).returncode
    assert not list(Path("/run/systemd/sessions").glob("[0-9]*"))


def start():
    for login in ("alice", "bob"):
        folder = home(login)
        folder.mkdir(mode=0o700)
        (folder / "parcela.yaml").write_text(MANIFEST)
        for p in (folder, folder / "parcela.yaml"):
            shutil.chown(p, login, login)
    provision(binary=STAGE)
    for login in ("alice", "bob"):
        assert "remote_dashboard" not in diagnosis(login)
    assert operator("--plan", "--enroll-tailnet")["plan"]
    run = cli("alice", "up")
    assert run["ready"] and not run["shares"]
    cli("alice", "down", "--if-run", run["run"])
    assert not cli("alice", "status")["active"]
    send("local")
    data = wait("install")
    if not data:
        return None
    assert set(data) == {"key"}
    # The host writes the key only after preflight. A private pipe feeds it
    # to the installer. No argv, project file, initrd, or console copy.
    r, w = os.pipe()
    with os.fdopen(w, "wb") as writer:
        writer.write(data.pop("key").encode("ascii") + b"\n")
    with os.fdopen(r, "rb") as reader:
        result = operator("--enroll-tailnet", file=reader)
    assert result["changed"]
    return {k: result[k] for k in ("name", "device")}


def identity():
    result = operator("--plan", "--enroll-tailnet")
    return {k: result[k] for k in ("name", "device")}


def dashboard_reason(remote):
    # Only the fixed private_status reasons may leave the guest.
    if not remote:
        return "dashboard_missing"
    if remote.get("ready"):
        return "url_mismatch"
    for reason in ("edge_unavailable", "private_device_unavailable",
                   "certificate_unavailable", "private_agent_unavailable"):
        if remote.get("reason") == reason:
            return reason
    return "unknown"


def authorize(receipt, peer):
    host = receipt["device"]["fqdn"]
    assert peer["confirmed"] == receipt
    config = dict(receipt, names="services", dashboard=["alice"], acknowledge_public_ct=True)
    if not json.loads(APPROVED.read_text()).get("tailnet"):
        provision(config)
    else:
        assert json.loads(APPROVED.read_text())["tailnet"] == config
    remote = {}
    deadline = time.monotonic() + 135
    while time.monotonic() < deadline:
        remote = diagnosis("alice").get("remote_dashboard", {})
        if remote.get("url") == f"https://{host}/" and remote.get("ready"):
            break
        time.sleep(1)
    else:
        send("dashboard_timeout", reason=dashboard_reason(remote))
        raise TimeoutError("dashboard")
    assert "remote_dashboard" not in diagnosis("bob")
    assert not cli("alice", "status")["active"]
    assert not list(Path("/run/systemd/sessions").glob("[0-9]*"))
    send("private")
    return host


def approve(host, peer, reject):
    with Terminal("alice", menu=True) as terminal:
        terminal.choose(host, "p")
        assert host in terminal.read("invitation expires")
        send("invitation")
        code = wait("compare")["code"]
        assert isinstance(code, str) and re.fullmatch(r"[a-zA-Z0-9 -]{4,32}", code)
        message = terminal.read("Enter cancels")
        name = peer["node"]
        user = peer["user"]
        assert f"Approve {name} (user {user}) for alice on {host}?" in message
        assert "Comparison code  " + code + "\r\n" in message or "Comparison code  " + code + "\n" in message
        os.write(terminal.fd, b"wrong\n" if reject else code.encode("ascii") + b"\n")
        assert (terminal.proc.wait(timeout=20) != 0) == reject
    expected = [] if reject else [{"node": name, "user": user, "active": True}]
    assert devices("alice") == expected
    send("declined" if reject else "approved")


def session(host, peer):
    while True:
        data = json.loads(pipe.readline(1024))
        action = data.pop("action")
        assert not data
        if action == "pair" or action == "reject":
            approve(host, peer, action == "reject")
        elif action == "running":
            assert cli("alice", "status", "--wait")["ready"]
            send("running")
        elif action == "stopped":
            assert not cli("alice", "status")["active"]
            assert len((home("alice") / "setup-count").read_text().splitlines()) == 1
            send("stopped")
        elif action == "revoke":
            assert cli("alice", "ui", "--revoke", peer["node"]) == {"revoked": peer["node"]}
            assert not devices("alice")
            send("revoked")
        elif action in ("reboot", "logout"):
            return action
        else:
            raise ValueError("invalid action")


def uninstall(*args):
    result = subprocess.run([STAGE, "--json", "uninstall", *args], stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=90)
    assert result.returncode == 0
    return json.loads(result.stdout).get("tailnet")


def retire(receipt=None):
    # Both the installer and the device helper may be fenced during
    # interrupted removal. Resume that exact uninstall with the same build.
    plan = uninstall("--plan")
    if receipt:
        assert plan and all(plan[k] == receipt[k] for k in ("name", "device"))
    else:
        send("retirement", receipt={k: plan[k] for k in ("name", "device")} if plan else None)
        assert not wait("retire")
    if plan and plan["device"] is None:
        # Read the existing SDK record without stdin. Never supply another
        # key, attest to removal or delete an unresolved device.
        previous = plan["name"]
        recovered = operator("--enroll-tailnet")
        assert recovered["name"] == previous and recovered["device"]
        plan = uninstall("--plan")
        assert plan["name"] == previous and plan["device"] == recovered["device"]
    result = uninstall()
    if plan:
        assert result["name"] == plan["name"] and result["device"] == plan["device"]
        assert result["logout"] == "logged_out"
    else:
        assert result is None
    return "signed_out" if plan else "unenrolled"


def logout(receipt=None):
    outcome = retire(receipt)
    assert not Path(CURRENT).exists() and not Path("/usr/local/bin/parcela").is_symlink()
    assert (home("alice") / "parcela.yaml").is_file()
    if receipt:
        assert outcome == "signed_out"
        send(outcome)
    else:
        send("retired", outcome=outcome)


def main():
    assert __debug__ and os.geteuid() == 0 and Path(__file__) == Path("/proof.py")
    assert {"parcelavm", "parcelalive"} <= set(Path("/proc/cmdline").read_text().split())
    assert len(os.listdir("/sys/class/net")) == 2
    fresh = Path("/sys/block/vda/serial").read_text().strip() == "device-install"
    if "parcelaretire" in Path("/proc/cmdline").read_text().split():
        assert not fresh
        send("preflight")
        logout()
        return
    internet()
    send("preflight")
    receipt = start() if fresh else identity()
    if not receipt:
        return
    send("receipt", receipt=receipt)
    peer = wait("policy")
    assert receipt["name"] and receipt["device"]
    if peer:
        host = authorize(receipt, peer)
        if session(host, peer) == "reboot":
            send("reboot")
            return
    logout(receipt)


if __name__ == "__main__":
    try:
        port, = [p for p in Path("/sys/class/virtio-ports").glob("vport*")
                 if (p/"name").read_text().strip() == "parcela.test-control"]
        path=Path("/dev", port.name)
        path.chmod(0o600)
        with path.open("r+b", buffering=0) as pipe:
            main()
    except Exception as error:
        # Do not print request or response contents, codes or trace locals.
        sites = [(Path(f.filename).name, f.lineno) for f in traceback.extract_tb(error.__traceback__)
                 if f.filename in ("/proof.py", "/device.py", "/accounts.py")]
        print("GUEST failure", sites, flush=True)
        raise SystemExit(1)
