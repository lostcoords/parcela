"""Two ACPI S3 cycles in the disposable installation around active review traffic."""
from contextlib import contextmanager, nullcontext
import os
from pathlib import Path
import pwd
import select
import signal
import sys
import time

import reviews
from accounts import poll


def require_guest():
    flags = Path("/proc/cmdline").read_text().split()
    if not (__debug__ and sys.argv[0] == "/native-device.py" and os.geteuid() == 0
            and {"parcelavm", "parcelareviewsuspend"}.issubset(flags)
            and Path("/sys/class/dmi/id/product_name").read_text().strip() == "ParcelaReviewSuspend"
            and Path("/sys/block/vda/serial").read_text().strip() == "device-install"
            and os.listdir("/sys/class/net") == ["lo"]):
        sys.exit("requires the disposable review suspend guest")


@contextmanager
def stall(controller):
    proc = Path("/proc", str(controller))

    def stopped():
        return "State:\tT (stopped)" in (proc / "status").read_text()

    fd = os.pidfd_open(controller)
    try:
        assert controller > 1 and proc.stat().st_uid == pwd.getpwnam(reviews.ROLE).pw_uid
        assert reviews.pid() == controller
        signal.pidfd_send_signal(fd, signal.SIGSTOP)
        try:
            poll(stopped, 1)
            yield
            assert stopped()
        finally:
            signal.pidfd_send_signal(fd, signal.SIGCONT)
    finally:
        os.close(fd)


def cycle(mode, lifetime, started, handles, child, pending):
    require_guest()
    assert mode in ("suspend", "watchdog") and len(handles) == 2
    watchdog = mode == "watchdog"
    run = pending()
    controller = reviews.pid()
    assert run and controller > 1
    power = Path("/sys/power")
    (power / "mem_sleep").write_text("deep")
    assert "[deep]" in (power / "mem_sleep").read_text(), "guest requires ACPI S3"
    with stall(controller) if watchdog else nullcontext():
        assert not select.select(handles, [], [], 0)[0], "guest already exited"
        before = time.clock_gettime(time.CLOCK_BOOTTIME)
        active = time.monotonic()
        (power / "state").write_text("mem")
        resumed = time.monotonic()
        now = time.clock_gettime(time.CLOCK_BOOTTIME)
        slept = now - before - (resumed - active)
        assert slept > 20, f"approval interval not crossed in S3 ({slept:.3f}s)"
        if watchdog:
            assert slept > lifetime, "watchdog interval not crossed in S3"
        else:
            assert now - started < lifetime, "guest watchdog obscured approval expiry"

        # Keep the controller stopped in the watchdog case until the browser
        # observes the drain and both independently watched processes exit.
        print("CONTROL resumed", file=child.stdin, flush=True)
        assert select.select([child.stdout], [], [], 4)[0], "no browser response after wake"
        assert child.stdout.readline() == "REQUEST drained\n", "browser did not observe withdrawal"
        drain = time.monotonic() - resumed
        assert drain < 2.5, f"slow browser drain after resume ({drain:.3f}s)"
        print(f"PASS {mode} S3 {slept:.3f}s, stale fetch denied, WSS and SSE closed in {drain:.3f}s")
        if watchdog:
            for fd in handles:
                assert select.select([fd], [], [], 1)[0], "watchdog did not stop guest"
            assert pending() == run
            print("PASS independent watchdog stopped launcher and emulator with controller stalled and slot held")
    poll(reviews.ready, 25)
    assert reviews.pid() == controller
