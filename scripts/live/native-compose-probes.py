"""Pause real Docker CLI inspections only in the disposable Linux guest."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import signal
import time


def inspection():
    """Pin the exact eight-ID batch before pausing it, avoiding numeric PID reuse."""
    for command in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            if command.parent.stat().st_uid != Path("/home/alice").stat().st_uid:
                continue
            args = command.read_bytes().rstrip(b"\0").split(b"\0")
            if len(args) != 16 or args[0] != b"/usr/bin/docker" or args[5:8] != [b"container", b"inspect", b"--"]:
                continue
            fd = os.pidfd_open(int(command.parent.name))
            try:
                if command.read_bytes().rstrip(b"\0").split(b"\0") == args:
                    signal.pidfd_send_signal(fd, signal.SIGSTOP)
                    return fd
            except OSError:
                pass
            os.close(fd)
        except OSError:
            pass
    return None


@contextmanager
def delayed_probe():
    deadline = time.monotonic() + 25
    while (fd := inspection()) is None:
        assert time.monotonic() < deadline, "no batched probe of eight containers"
        time.sleep(.003)
    try:
        yield
    finally:
        try:
            signal.pidfd_send_signal(fd, signal.SIGCONT)
        except ProcessLookupError:
            pass
        os.close(fd)


def delayed_setup(guest, name, stop=""):
    source = guest.prepare(name)
    manifest = guest.MANIFEST.replace("[dependencies]", "[dependencies, gate]", 1)
    manifest += """  gate:
    command: 'echo started > gate-started; exec /usr/bin/sleep 900'
    healthcheck: test -f release-setup
""" + stop
    guest.owned(source / "parcela.yaml", manifest)
    return source


def blocked(guest, source):
    guest.guest.poll(lambda: (source / "gate-started").exists())
    status = guest.cli(source, "status")
    report = json.loads((Path(status["environment_file"]).parent / "owner.json").read_text())
    assert "gate" in report["children"] and "setup" not in report["children"]
    expected = {"status": "pending", "generation": status["generation"]}
    assert guest.resource(status["workspace"])["setup"] == expected
    assert not (source / "setup-count").exists()
    return status


def late_retention(guest):
    source = delayed_setup(guest, "late")
    with ThreadPoolExecutor(max_workers=1) as pool:
        start = pool.submit(guest.cli, source, "up", success=False)
        status = blocked(guest, source)
        notice = json.dumps({"schema": 1, "project": "archived", "source": str(source),
                             "checkout_identity": "born:1:2", "data": "/absent/offline"})
        folder = Path("/home/alice/.local/share/parcela/resources")
        digest = hashlib.sha256(notice.encode()).hexdigest()
        with open(folder / "inventory.lock") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            guest.owned(folder / (digest + ".retained"), notice)
        guest.owned(source / "release-setup", "yes")
        failure = start.result()["error"]
        assert "retained_data" in failure and digest in failure, failure
    guest.guest.poll(lambda: not guest.cli(source, "status")["active"])
    resource = guest.resource(status["workspace"])
    assert resource["setup"]["status"] == "fresh" and not resource["compose"]["program"]["active"]
    assert "retained_data" in guest.cli(source, "up", success=False)["error"]
    assert not (source / "setup-count").exists() and not guest.docker("ps", "-q")
    print("PASS late retention blocks health-gated setup, releases dependencies and requires fresh review", flush=True)


def interrupted_setup(guest):
    source = delayed_setup(guest, "interrupted", guest.STOP)
    guest.owned(source / "permit-stop", "yes")
    with ThreadPoolExecutor(max_workers=1) as pool:
        start = pool.submit(guest.cli, source, "up", success=False)
        status = blocked(guest, source)
        os.kill(status["owner_pid"], signal.SIGKILL)
        error = start.result()["error"]
        assert "setup_uncertain" in error, error
    waiting = guest.cli(source, "status")
    assert waiting["active"] and waiting["cleanup_failed"] and not (source / "stop-count").exists(), waiting
    run = status["run"]
    assert guest.inventory(status["workspace"])["program"]["active"]["run"] == run
    stopped = guest.cli(source, "down", "--if-run", run)
    assert not stopped["active"] and stopped["state"] == "stopped", stopped
    assert "run_changed" in guest.cli(source, "down", "--if-run", run, success=False)["error"]
    assert (source / "stop-count").read_text() == "attempt\n"
    resource = guest.resource(status["workspace"])
    assert resource["setup"] == {"status": "pending", "generation": status["generation"]}
    assert not resource["compose"]["program"]["active"] and not guest.docker("ps", "-q")
    assert "setup_uncertain" in guest.cli(source, "up", success=False)["error"]
    assert not (source / "setup-count").exists()
    print("PASS missing setup registration permits one exact cleanup and leaves setup for explicit resolution", flush=True)


def resume_after_withdrawal(guest, source):
    accounts = guest.guest
    for in_flight in (False, True):
        active = guest.cli(source, "up")
        origin = active["endpoints"][0]["url"]
        owner = os.pidfd_open(active["owner_pid"])
        reader = guest.inventory(active["workspace"])["observed"]["containers"]["reader"]
        try:
            with delayed_probe():
                if in_flight:
                    # Let the CLI finish while the owner cannot consume its result.
                    signal.pidfd_send_signal(owner, signal.SIGSTOP)
            time.sleep(.45)
            if not in_flight:
                signal.pidfd_send_signal(owner, signal.SIGSTOP)
            guest.docker("container", "stop", "--timeout", "1", reader)
            accounts.poll(lambda: accounts.request(origin, status=None)[0].status == 503)
            assert not guest.cli(source, "status")["application_ready"]
        finally:
            signal.pidfd_send_signal(owner, signal.SIGCONT)
            os.close(owner)
        with delayed_probe():
            end = time.monotonic() + 1
            while time.monotonic() < end:
                status = guest.cli(source, "status")
                assert not status["application_ready"] and not status["ready"], status
                accounts.request(origin, status=503)
                time.sleep(.04)
        accounts.poll(lambda: not guest.cli(source, "status")["active"], seconds=24)
        final = guest.cli(source, "status")
        assert final["state"] == "failed" and not final["cleanup_failed"] and not guest.docker("ps", "-q"), final
    print("PASS paused owners cannot republish while the first post-withdrawal inspection is pending", flush=True)


def exercise(guest):
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    late_retention(guest)
    interrupted_setup(guest)
    accounts = guest.guest
    source = guest.prepare("probes")
    service_names = [f"worker{i}" for i in range(6)]
    entries = "".join(
        f"  {name}:\n    image: parcela-fixture:offline\n    network_mode: none\n    command: [/usr/bin/sleep, '900']\n"
        for name in service_names
    )
    guest.owned(source / "compose.yaml", guest.COMPOSE.replace("\nvolumes:", "\n" + entries + "volumes:"))
    guest.owned(source / "parcela.yaml", guest.MANIFEST.replace("[reader, writer]", "[reader, writer, " + ", ".join(service_names) + "]"))

    def status():
        return guest.cli(source, "status")

    with ThreadPoolExecutor(max_workers=2) as pool:
        start = pool.submit(guest.cli, source, "up", success=False)
        with delayed_probe():
            starting = status()
            marker = Path(starting["environment_file"]).parent / "stop.json"
            assert starting["active"] and not starting["ready"] and not (source / "setup-count").exists()
            stopping = pool.submit(guest.cli, source, "down", "--if-run", starting["run"])
            accounts.poll(lambda: json.loads(marker.read_text()) == starting["run"], seconds=3)
        assert start.result()["error"]
        stopped = stopping.result()
        assert stopped["state"] == "stopped" and not stopped["active"], stopped
    assert not (source / "setup-count").exists() and not guest.docker("ps", "-q")
    active = guest.cli(source, "up")
    assert active["ready"] and active["run"] != starting["run"]
    assert (source / "setup-count").read_text() == "setup\n"
    print("PASS exact stop during the final eight-container probe leaves setup fresh for the next run", flush=True)

    origin = active["endpoints"][0]["url"]
    with closing(accounts.connect(origin)) as conn:
        conn.request("GET", "/events")
        response = conn.getresponse()
        assert response.status == 200 and response.readline().startswith(b"data:")
        with delayed_probe():
            end = time.monotonic() + 1.3
            while time.monotonic() < end:
                assert response.readline(), "healthy stream closed during a slow probe"
            assert status()["ready"]
        assert response.readline()
        with delayed_probe():
            accounts.poll(lambda: accounts.request(origin, status=None)[0].status == 503, seconds=5)
            end = time.monotonic() + 2
            while response.readline():
                assert time.monotonic() < end, "stream remained live past the probe deadline"
    accounts.poll(lambda: not status()["active"], seconds=24)
    final = status()
    assert final["state"] == "failed" and not final["cleanup_failed"] and not guest.docker("ps", "-q"), final
    print("PASS a delayed eight-ID inspection preserves live SSE and missing its deadline withdraws the graph", flush=True)
    resume_after_withdrawal(guest, source)
