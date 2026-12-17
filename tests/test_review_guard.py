"""Exercise the real Linux namespace guardian without a VM or host listener."""
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import unittest


def fake_harness():
    """Send process handles, never host PIDs, back to the regression."""
    stage = Path(os.environ['TMPDIR']) / 'review'
    stage.mkdir(mode=0o700)
    lease = stage / 'grant'
    lease.write_text('private')
    (stage / 'unrelated').symlink_to(sys.argv[2])
    child = subprocess.Popen(['/bin/sleep', '30'], start_new_session=True)
    with socket.socket(fileno=0) as control:
        socket.send_fds(control, [json.dumps({
            'mount': stage.stat().st_dev,
            'caps': next(line.split()[1] for line in Path('/proc/self/status').read_text().splitlines()
                         if line.startswith('CapEff:')),
        }).encode()], [os.pidfd_open(pid) for pid in (1, os.getpid(), child.pid)])
        if control.recv(1) == b'?':
            control.sendall(lease.read_bytes())


@unittest.skipUnless(sys.platform == 'linux' and hasattr(os, 'pidfd_open')
                     and shutil.which('unshare') and os.getuid(), 'Linux user namespaces required')
class ReviewGuard(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if subprocess.call(['unshare', '--user', '--map-current-user', '--', 'true'],
                           stderr=subprocess.DEVNULL):
            raise unittest.SkipTest('unprivileged user namespaces disabled')

    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.retained = root / 'retained'
        self.retained.write_text('keep')

    def start(self, timeout=15):
        parent, child = socket.socketpair()
        self.addCleanup(parent.close)
        with child:
            process = subprocess.Popen(
                [sys.executable, '-IB', __file__, '--guard', str(timeout), self.retained],
                stdin=child, stdout=subprocess.DEVNULL)
        self.addCleanup(self.stop, process)
        parent.settimeout(5)
        data, fds, _, _ = socket.recv_fds(parent, 1024, 3)
        for fd in fds:
            self.addCleanup(os.close, fd)
        self.assertEqual(len(fds), 3)
        state = json.loads(data)
        self.assertEqual(int(state['caps'], 16), 0)
        self.assertNotEqual(state['mount'], os.stat('/dev/shm').st_dev)
        return process, parent, fds, state['mount']

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.kill()
        process.wait(timeout=5)

    def assert_reaped(self, process, fds):
        process.wait(timeout=5)
        for fd in fds:
            self.assertTrue(select.select([fd], [], [], 5)[0], 'process survived teardown')
        self.assertEqual(self.retained.read_text(), 'keep')

    def test_crashes_reap_detached_workers_without_touching_other_generations(self):
        sibling, pipe, sibling_fds, mount = self.start()
        for victim in ['wrapper', 'guardian', 'harness']:
            with self.subTest(victim=victim):
                process, _, fds, other = self.start()
                self.assertNotEqual(other, mount)
                if victim == 'wrapper':
                    process.kill()
                else:
                    signal.pidfd_send_signal(fds[0 if victim == 'guardian' else 1], signal.SIGKILL)
                self.assert_reaped(process, fds)
                self.assertNotEqual(process.returncode, 0)
                self.assertIsNone(sibling.poll())
        pipe.sendall(b"?")
        self.assertEqual(pipe.recv(16), b'private')
        self.assert_reaped(sibling, sibling_fds)
        self.assertEqual(sibling.returncode, 0)

    def test_stopped_harness_still_expires(self):
        process, _, fds, _ = self.start(timeout=1)
        signal.pidfd_send_signal(fds[1], signal.SIGSTOP)
        self.assert_reaped(process, fds)
        self.assertEqual(process.returncode, 124)


if __name__ == '__main__':
    if sys.argv[1:2] == ['--guard']:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts/live'))
        import review_guard
        if os.getpid() != 1:
            review_guard.enter()
        sys.exit(review_guard.supervise(
            [sys.executable, '-IB', __file__, '--worker', sys.argv[3]], float(sys.argv[2])))
    elif sys.argv[1:2] == ['--worker']:
        fake_harness()
    else:
        unittest.main()
