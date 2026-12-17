"""One trusted review fixture per disposable PID namespace. Linux only."""
import ctypes
import os
from pathlib import Path
import select
import subprocess
import sys
import time


def enter():
    # No host process IDs are recorded, looked up or signalled. unshare
    # makes our PID 1 die with its outer process, even on SIGKILL.
    os.execv('/usr/bin/unshare', [
        'unshare', '--user', '--map-current-user', '--keep-caps',
        '--mount', '--mount-proc', '--propagation', 'private',
        '--pid', '--fork', '--kill-child=SIGKILL', '--',
        sys.executable, '-IB', *sys.argv,
    ])


def supervise(command, seconds):
    if os.getuid() == 0 or os.getpid() != 1 or os.readlink('/proc/self') != '1':
        raise RuntimeError('expected private, unprivileged namespace init')

    # Fresh staging for every generation, never a path recovered from a
    # possibly stale record. Do not fall back to an ordinary host directory.
    target = '/dev/shm'
    before = os.stat(target).st_dev
    libc = ctypes.CDLL(None, use_errno=True)
    flags = 2 | 4  # MS_NOSUID | MS_NODEV
    if libc.mount(b'tmpfs', os.fsencode(target), b'tmpfs', flags,
                  b'size=4G,mode=0700') != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), 'private review tmpfs')
    if os.stat(target).st_dev == before:
        raise RuntimeError('private staging unavailable')

    # Drop every namespace capability before the trusted harness starts.
    # PID 1 exits on the first of harness completion or a host deadline.
    # Exiting PID 1 tears down the entire tree, including detached sessions.
    deadline = time.clock_gettime(time.CLOCK_BOOTTIME) + seconds
    child = subprocess.Popen([
        '/usr/bin/setpriv', '--no-new-privs', '--ambient-caps=-all',
        '--inh-caps=-all', '--bounding-set=-all', '--', *command,
    ], env=dict(os.environ, TMPDIR=target))
    fd = os.pidfd_open(child.pid)
    try:
        while (remaining := deadline - time.clock_gettime(time.CLOCK_BOOTTIME)) > 0:
            # Recheck CLOCK_BOOTTIME after resume, even on Python 3.12.
            if select.select([fd], [], [], min(remaining, .25))[0]:
                result = child.wait()
                return result if result >= 0 else 128 - result
        print('review harness deadline exceeded', file=sys.stderr)
        return 124
    finally:
        os.close(fd)


if __name__ == '__main__':
    if os.getuid() == 0 or len(sys.argv) < 2 or sys.argv[1] not in {'pr', 'route', 'route-browser'}:
        raise SystemExit('use a non-root review check entry point')
    if os.getpid() != 1:
        enter()
    mode, *args = sys.argv[1:]
    if mode == 'route-browser':
        mode = 'route'
        args.insert(0, '--browser')
    script = Path(__file__).with_name(mode + '-check.sh')
    # This outer bound includes signature checks, compilation and packing.
    # The narrower guest and reviewer deadlines still apply within it.
    sys.exit(supervise(['/bin/bash', script, *args], 300))
