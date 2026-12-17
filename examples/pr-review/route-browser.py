"""Connect the trusted Playwright driver to the offline reviewer controller."""
from contextlib import ExitStack
import errno
import importlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).parent))
probe = importlib.import_module('route-probe')


def fixture(peer, body):
    # Deliberately send guest cookies and active content. Only the explicitly
    # allowed bytes should be able to leave the controller.
    peer.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n'
                 b'Set-Cookie: secret=guest-only\r\nRefresh: 0; url=/escape\r\n'
                 b'X-Guest: guest-only\r\nContent-Length: ' + str(len(body)).encode() + b'\r\n\r\n' + body)


def drive(stack, reader, writer, review, vm=None):
    sessions = {}
    synthetic = {}
    for name, owner in [('a', 'alice'), ('b', 'bob'), ('c', 'carol')]:
        if vm and name != 'c':
            channel = stack.enter_context(probe.guest(*vm, name))
        else:
            channel, peer = socket.socketpair()
            page = b'<script>window.untrusted = true</script>' if name == 'c' else f'fixture {name}'.encode()
            synthetic[name] = (stack.enter_context(peer), page)
        sessions[name] = stack.enter_context(probe.reviewer(channel, owner, review, duration=40))

    # Only ephemeral origins go to Playwright. Grant and token stay here.
    print(json.dumps([s.grant.origin for s in sessions.values()]), file=writer, flush=True)
    for line in reader:
        name, origin, path = json.loads(line)
        result = b'denied'
        if name == 'revoke-a':
            viewer = sessions.pop('a')
            viewer.control.send('revoke')
            viewer.closed()
            result = b'revoked'
        elif name in sessions and path == '/':
            viewer = sessions[name]
            simulate = name in synthetic and origin == viewer.grant.origin
            if simulate:
                peer, page = synthetic[name]
                fixture(peer, page)
            result = viewer.request(path, origin=origin)
            if simulate:
                # The real guest checks the same header allowlist before serving.
                request = b'GET / HTTP/1.1\r\nHost: 127.0.0.1:32500\r\nConnection: keep-alive\r\n\r\n'
                assert peer.recv(len(request), socket.MSG_WAITALL) == request
        print(json.dumps(result.decode()), file=writer, flush=True)
    assert 'a' not in sessions
    sessions['c'].closed()  # Rejected HTML closed the guest channel.


def main():
    assert os.getuid() != 0
    if len(sys.argv) == 3:
        root, kernel = Path(sys.argv[1]), sys.argv[2]
        with ExitStack() as stack:
            drive(stack, sys.stdin, sys.stdout, probe.inspect_review(root), (root, kernel))
        # Count guest-side reads after teardown. Cross-reviewer attempts,
        # management requests and the revoked session must never arrive.
        for name in ('a', 'b'):
            console = (root / name / 'console').read_bytes()
            assert console.count(f'FIXTURE SERVED {name}'.encode()) == 2
        print('PASS each guest saw exactly two authorized requests', file=sys.stderr)
        return

    assert len(sys.argv) == 1 and socket.if_nameindex() == [(1, 'lo')]
    with socket.socket() as test:
        assert test.connect_ex(('127.0.0.1', 32500)) == errno.ENETUNREACH
    review = {'repository_id': 123, 'number': 42, 'head_sha': '1' * 40}
    with (subprocess.Popen(['node', 'route-browser.cjs'], text=True,
                           stdin=subprocess.PIPE, stdout=subprocess.PIPE) as driver,
          ExitStack() as stack):
        drive(stack, driver.stdout, driver.stdin, review)
        assert driver.wait() == 0
    print('PASS offline Chromium isolated two reviewers, refused active content, and withdrew one session')


if __name__ == '__main__':
    main()
