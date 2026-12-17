"""Connect a trusted Playwright driver to the offline probe's real policy via private pipes."""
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
    # Only the HTTP response is synthetic. The controller must discard every
    # header and refuse active content, even from the selected service.
    peer.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n'
                 b'Set-Cookie: secret=guest-only\r\nRefresh: 0; url=/escape\r\n'
                 b'X-Guest: guest-only\r\nContent-Length: ' + str(len(body)).encode() + b'\r\n\r\n' + body)


def main():
    assert os.getuid() != 0 and socket.if_nameindex() == [(1, 'lo')]
    with socket.socket() as test:
        assert test.connect_ex(('127.0.0.1', 32500)) == errno.ENETUNREACH
    one, guest_a = socket.socketpair()
    two, guest_b = socket.socketpair()
    three, guest_c = socket.socketpair()
    review = {'repository_id': 123, 'number': 42, 'head_sha': '1' * 40}
    with (guest_a, guest_b, guest_c, probe.reviewer(one, 'alice', review) as a,
          probe.reviewer(two, 'bob', review) as b, probe.reviewer(three, 'carol', review) as c,
          subprocess.Popen(['node', 'route-browser.cjs'], text=True,
                           stdin=subprocess.PIPE, stdout=subprocess.PIPE) as driver):
        # Only synthetic origins go to Playwright. Grant and token stay here.
        print(json.dumps([a.grant.origin, b.grant.origin, c.grant.origin]), file=driver.stdin, flush=True)
        sessions = {
            'a': (a, guest_a, b'fixture a'),
            'b': (b, guest_b, b'fixture b'),
            'c': (c, guest_c, b'<script>window.untrusted = true</script>'),
        }
        for line in driver.stdout:
            name, origin, path = json.loads(line)
            result = b'denied'
            if name == 'revoke-a':
                a.control.send('revoke')
                a.closed()
                del sessions['a']
                result = b'revoked'
            elif name in sessions and path == '/':
                viewer, peer, page = sessions[name]
                selected = origin == viewer.grant.origin
                if selected:
                    fixture(peer, page)
                result = viewer.request(path, origin=origin)
                if selected:
                    # Verify that no browser cookies or grant reached the fixture.
                    request = b'GET / HTTP/1.1\r\nHost: 127.0.0.1:32500\r\nConnection: keep-alive\r\n\r\n'
                    assert peer.recv(len(request), socket.MSG_WAITALL) == request
            print(json.dumps(result.decode()), file=driver.stdin, flush=True)
        assert driver.wait() == 0 and 'a' not in sessions
        c.closed()  # Malformed page closed the guest channel.
    print('PASS offline Chromium isolated two reviewers, refused active content, and withdrew one session')


if __name__ == '__main__':
    main()
