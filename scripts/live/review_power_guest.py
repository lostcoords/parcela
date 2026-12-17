#!/usr/bin/python3 -IB
"""Only the dedicated diskless QEMU guest may run this power check."""
import os
import select
from pathlib import Path
import subprocess
import sys
import time


def uptime():
    return time.clock_gettime(time.CLOCK_BOOTTIME)


def main():
    if not (sys.argv[0] == '/check' and os.geteuid() == 0 and os.getppid() == 1
            and 'parcelapower' in Path('/proc/cmdline').read_text().split()
            and Path('/sys/class/dmi/id/product_name').read_text().strip() == 'ParcelaPowerFixture'
            and os.listdir('/sys/class/net') == ['lo']):
        sys.exit('requires the disposable Parcela power guest')

    marker = Path('/run/review-generation')
    if marker.exists():
        sys.exit('volatile generation survived reboot')
    boot = Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    marker.write_text(boot)
    print(f'\nPOWER fresh {boot}', flush=True)
    power = Path('/sys/power')
    (power / 'mem_sleep').write_text('deep')
    if '[deep]' not in (power / 'mem_sleep').read_text():
        sys.exit('guest requires ACPI S3')
    # The guest represents a machine running Parcela. Supervise a harmless
    # process with the same Python interpreter flags as the QEMU launcher.
    watch = Path('/watch.py').read_text()
    child = Path('/run/review-child')
    before = uptime()
    active = time.monotonic()
    with subprocess.Popen([
        sys.executable, '-ISB', '-c', watch, str(before + 5),
        '/bin/sh', '-c', 'echo $$ >/run/review-child; exec /bin/sleep 60',
    ]) as guard:
        while guard.poll() is None and uptime() < before + 2:
            if child.exists() and child.read_text().strip():
                break
            time.sleep(.01)
        else:
            sys.exit('watchdog failed to start the disposable process')
        pid = int(child.read_text())
        fd = os.pidfd_open(pid)
        (power / 'state').write_text('mem')
        resumed = time.monotonic()
        slept = uptime() - before - (resumed - active)
        status = guard.wait(timeout=2)
        elapsed = time.monotonic() - active
        exited = bool(select.select([fd], [], [], 0)[0])
        os.close(fd)
        if status != 124 or slept < 5 or elapsed >= 4 or not exited or Path(f'/proc/{pid}').exists():
            sys.exit(f'bad expiry status={status} suspended={slept:.2f} active={elapsed:.2f}')
    print(f'POWER expired suspended={slept:.2f} active={elapsed:.2f}', flush=True)
    # Leave an active generation in RAM. The host harness resets this guest
    # without running any cleanup hooks.
    with subprocess.Popen([sys.executable, '-ISB', '-c', watch, str(uptime() + 30),
                           '/bin/sleep', '60']) as guard:
        time.sleep(.3)
        children = Path(f'/proc/{guard.pid}/task/{guard.pid}/children')
        if guard.poll() is not None or marker.read_text() != boot or not children.read_text().strip():
            sys.exit('failed to prepare active generation')
        print('POWER reset-ready', flush=True)
        guard.wait()


if __name__ == '__main__':
    main()
