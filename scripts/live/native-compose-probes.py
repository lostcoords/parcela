"""Pause real Docker CLI inspections only in the disposable Linux guest."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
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


def exercise(guest):
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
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
