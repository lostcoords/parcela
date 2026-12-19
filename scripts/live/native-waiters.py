"""Run in the second, 443-only installation of the networkless systemd guest."""
import http.client
import json
import os
from pathlib import Path
import pwd
import signal
import socket
import ssl
import subprocess
import time
from urllib.parse import urlsplit


def wait_for(condition, limit=12):
    deadline = time.monotonic() + limit
    while not condition():
        assert time.monotonic() < deadline, condition
        time.sleep(0.06)


def home(user):
    return Path("/home", user, "limited")


def start(user, *args):
    return subprocess.Popen(["setpriv", "--reuid=" + user, "--regid=" + user, "--init-groups",
                             "env", "HOME=/home/" + user, "USER=" + user, "INHERIT_TEST=bad",
                             "parcela", "--json", "-C", home(user), *args],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def finish(process, success=True):
    output, error = process.communicate(timeout=15)
    assert (process.returncode == 0) == success, (output, error)
    return json.loads(output if success else error)


def command(user, *args):
    return finish(start(user, *args))


def main():
    users = ("alice", "bob")
    for user in users:
        entry = pwd.getpwnam(user)
        project = home(user)
        project.mkdir(mode=0o700)
        manifest = project / "parcela.yaml"
        manifest.write_text("""version: 1
project: limited
readiness_timeout_seconds: 90
hooks:
  setup:
    command: 'test -z "$INHERIT_TEST" && echo $$ >> touched && exec /usr/bin/sleep 120'
services:
  web:
    command: 'exec /usr/bin/python -m http.server "$PORT" --bind 127.0.0.1'
    http: {healthcheck: /}
""")
        for item in [project, manifest]:
            os.chown(item, entry.pw_uid, entry.pw_gid)
    launches = {user: start(user, "up") for user in users}
    wait_for(lambda: any(p.poll() is not None for p in launches.values()))
    loser, = [user for user, proc in launches.items() if proc.poll() is not None]
    winner, = [user for user in users if user != loser]
    assert finish(launches[loser], False)["error"] == "no_free_backend_ports"
    wait_for(lambda: (home(winner) / "touched").exists())
    assert not (home(loser) / "touched").exists()
    state = command(winner, "status")
    assert state["active"] and not state["ready"] and state["endpoints"][0]["backend_port"] == 28641
    subprocess.run(["systemctl", "restart", "parcela-edge"], check=True, timeout=10)
    wait_for(lambda: command(loser, "doctor")["edge"] == "reachable")
    # The edge answers direct doctor probes before the background agent
    # has replaced its stale control stream. Require an actual new lease ack.
    checkpoint = command(loser, "status")["observed_ms"]
    wait_for(lambda: (command(loser, "status")["last_renewal_ms"] or 0) > checkpoint)
    assert not command(loser, "status")["active"]
    rejected = finish(start(loser, "up"), False)
    assert rejected["error"] == "no_free_backend_ports", rejected
    assert not (home(loser) / "touched").exists()
    print("PASS one shared port stays reserved during setup and edge restart, loser executes no hooks", flush=True)

    # One pending up occupies a wait slot. Overflow is bounded, while ordinary
    # status, doctor and stop calls have their own capacity. Reclaim abandoned
    # waits before allowing the CLI to disconnect from a long setup.
    waits = [start(winner, "status", "--wait") for _ in range(48)]
    wait_for(lambda: sum(p.poll() is not None for p in waits) >= 17)
    accepted = [p for p in waits if p.poll() is None]
    assert len(accepted) == 31, len(accepted)
    for proc in waits:
        if proc not in accepted:
            assert "too_many_waiters" in finish(proc, False)["error"]
    assert command(winner, "status")["run"] == state["run"]
    for proc in accepted:
        proc.kill()
        proc.wait(timeout=2)
    time.sleep(0.6)
    observers = [launches[winner], start(winner, "status", "--wait")]
    # Healthy setup can outlast the 12-second unavailability grace period.
    time.sleep(13.5)
    assert all(p.poll() is None for p in observers)
    owner = command(winner, "status")["owner_pid"]
    os.kill(owner, signal.SIGSTOP)
    try:
        wait_for(lambda: command(winner, "status")["state"] == "unavailable", limit=4)
        assert all(p.poll() is None for p in observers)
        wait_for(lambda: all(p.poll() is not None for p in observers), limit=15)
        for proc in observers:
            assert "owner_unavailable" in finish(proc, False)["error"]
        stale = command(winner, "status")
        assert stale["active"] and stale["run"] == state["run"] and not stale["ready"]
        assert stale["endpoints"][0]["route"] == "owner_unavailable"
    finally:
        os.kill(owner, signal.SIGCONT)
    wait_for(lambda: command(winner, "status")["state"] == "starting")
    survivors = [start(winner, "up"), *(start(winner, "status", "--wait") for _ in range(3))]
    time.sleep(0.6)
    assert all(p.poll() is None for p in survivors)
    before = time.monotonic()
    stopped = command(winner, "down", "--if-run", state["run"])
    assert time.monotonic() - before < 6 and stopped["state"] == "stopped", stopped
    for proc in survivors:
        assert "error" in finish(proc, False)
    wait_for(lambda: not command(winner, "status")["active"])
    setup_pid = int((home(winner) / "touched").read_text().strip())
    assert not Path("/proc", str(setup_pid)).exists()
    print("PASS 48 concurrent waits, bounded overflow, abandoned waits reclaimed, long setup waits bounded on owner loss, setup stop completes", flush=True)

    # Reuse the released lease from a different account. A different approved
    # manifest does not inherit the winning account's setup or shell context.
    manifest = home(loser) / "parcela.yaml"
    manifest.write_text(manifest.read_text().replace(" && exec /usr/bin/sleep 120", ""))
    state = command(loser, "up")
    endpoint, = state["endpoints"]
    url = urlsplit(endpoint["url"])
    assert url.port is None and url.hostname.endswith(".localhost") and endpoint["backend_port"] == 28641
    trust = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    for address in ("127.0.0.1", "::1"):
        with socket.create_connection((address, 443), timeout=4) as raw:
            with trust.wrap_socket(raw, server_hostname=url.hostname) as stream:
                connection = http.client.HTTPConnection(url.hostname, port=443)
                connection.sock = stream
                connection.request("GET", "/", headers={"Host": url.hostname})
                response = connection.getresponse()
                assert response.status == 200 and b"parcela.yaml" in response.read()
    command(loser, "down", "--if-run", state["run"])
    wait_for(lambda: not command(loser, "status")["active"])
    print("PASS portless HTTPS on both loopbacks and one-port handoff after verified cleanup", flush=True)


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert Path(__file__) == Path("/native-waiters.py") and os.getppid() > 1
    main()
