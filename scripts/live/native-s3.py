"""Wake only this networkless KVM child via QMP on anonymous pipes."""
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import time


def drive(machine, intervals):
    def command(name):
        machine.stdin.write(json.dumps({"execute": name}).encode() + b"\n")
        machine.stdin.flush()

    expected = ["SUSPEND", "WAKEUP"] * len(intervals)
    events = []
    wake_at = None
    while True:
        wait = None if wake_at is None else max(0, wake_at - time.monotonic())
        if not select.select([machine.stdout], [], [], wait)[0]:
            command("system_wakeup")
            wake_at = None
            continue
        line = machine.stdout.readline()
        if not line:
            break
        reply = json.loads(line)
        if "error" in reply:
            sys.exit(f"QMP command failed: {reply}")
        if "QMP" in reply:
            command("qmp_capabilities")
        event = reply.get("event")
        if event in ("SUSPEND", "WAKEUP"):
            events.append(event)
            if events != expected[:len(events)] or wake_at is not None:
                sys.exit(f"unexpected S3 transition or early guest wake: {events}")
            if event == "SUSPEND":
                wake_at = time.monotonic() + intervals[len(events) // 2]
    if machine.wait(timeout=4) or events != expected:
        sys.exit(f"guest failed or missed S3 transitions: {events}")


def main():
    if os.geteuid() == 0:
        sys.exit("run as a non-root user")
    product, intervals = {
        "routes": ("ParcelaNativeSuspend", [8, 8]),
        "review": ("ParcelaReviewSuspend", [23, 78]),
    }[sys.argv[1]]
    console = Path("console")
    with subprocess.Popen([
        *sys.argv[2:], "-serial", "file:console", "-qmp", "stdio", "-machine", "pc,accel=kvm",
        "-global", "PIIX4_PM.disable_s3=0", "-smbios", "type=1,product=" + product,
    ], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as machine:
        try:
            drive(machine, intervals)
        finally:
            if machine.poll() is None:
                machine.kill()
            if console.exists():
                with console.open("rb") as log:
                    shutil.copyfileobj(log, sys.stdout.buffer)


if __name__ == "__main__":
    main()
