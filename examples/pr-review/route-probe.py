"""Disposable host-only integration probe. No public listener or real PR support."""
import base64
import contextlib
from dataclasses import dataclass, replace
import errno
import hashlib
import http.client
import json
import multiprocessing
import os
from pathlib import Path
import secrets
import select
import signal
import socket
import struct
import subprocess
import sys
import time


@dataclass(frozen=True)
class Grant:
    owner: str
    reviewer: str
    run: str
    generation: int
    service: str
    review: dict
    expires: float

    @property
    def origin(self):
        return f'https://{self.run}.preview.invalid'


@contextlib.contextmanager
def guest(root, kernel, label):
    """One private, host-initiated channel to the exact child we started."""
    directory = root / label
    directory.mkdir(mode=0o700)
    path = directory / 'web.sock'
    args = [
        'setpriv', '--pdeathsig', 'KILL', 'prlimit', '--fsize=1048576:1048576', '--',
        'qemu-system-x86_64', '-nodefaults', '-nic', 'none', '-no-reboot', '-display', 'none',
        '-machine', 'accel=kvm', '-cpu', 'host', '-m', '3072', '-smp', '1', '-serial', 'stdio',
        '-device', 'virtio-serial-pci',
        '-chardev', f'socket,id=web,path={path},server=on,wait=off',
        '-device', 'virtserialport,chardev=web,name=parcela.web',
        '-kernel', kernel, '-initrd', root / 'root.cpio',
        '-append', f'console=ttyS0 quiet panic=1 parcelavm routefixture={label} systemd.firstboot=no '
                   'systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no',
    ]
    log = directory / 'console'
    with log.open('wb') as output, socket.socket(socket.AF_UNIX) as channel:
        child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 20

            def wait(check):
                while not check():
                    if child.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(f'guest failed: {log.read_bytes()[-2300:]!r}')
                    time.sleep(.05)

            wait(path.is_socket)
            assert path.stat().st_uid == os.getuid() and not path.stat().st_mode & 0o077
            channel.connect(str(path))
            pid, uid, _ = struct.unpack('3i', channel.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            assert (pid, uid) == (child.pid, os.getuid())
            wait(lambda: b'FIXTURE READY' in log.read_bytes())
            yield channel
        finally:
            child.kill()
            child.wait(timeout=4)


class RejectedPage(ValueError):
    """A guest response cannot enter the text-only viewer."""


def exchange(channel, route):
    # Reconstruct a fixed request. No credentials, client headers, user URLs,
    # paths to the dashboard or arbitrary guest destinations are forwarded.
    headers = f'GET {route} HTTP/1.1\r\nHost: 127.0.0.1:32500\r\n'
    if route == '/ws':
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        headers += ('Connection: Upgrade\r\nUpgrade: websocket\r\n'
                    f'Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n')
    else:
        headers += 'Connection: keep-alive\r\n'
    channel.sendall((headers + '\r\n').encode())
    with http.client.HTTPResponse(channel) as response:
        response.begin()
        if route == '/':
            if response.status != 200 or response.chunked or response.length != 9:
                raise RejectedPage
            # Only this synthetic text can leave the gateway. No active content,
            # cookies, redirects or other guest-controlled response headers.
            body = response.read()
            if body not in (b'fixture a', b'fixture b', b'fixture c'):
                raise RejectedPage
            return body
        expected = hashlib.sha1((key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()
        assert response.status == 101 and response.getheader('Upgrade') == 'websocket'
        assert response.getheader('Connection') == 'Upgrade'
        assert response.getheader('Sec-WebSocket-Accept') == base64.b64encode(expected).decode()
        return b'upgraded'


def controller(grant, secret, control, channel, client):
    """Private test control pipe; only this process holds the open stream."""
    # Drop host IP connectivity after receiving the pre-connected Unix
    # descriptor. Even an accidental loopback fallback must fail.
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    assert socket.if_nameindex() == [(1, 'lo')]
    with socket.socket() as probe:
        assert probe.connect_ex(('127.0.0.1', 32500)) == errno.ENETUNREACH
    channel.settimeout(.5)
    client.settimeout(.5)
    upgraded = False
    with control, channel, client:
        while (remaining := grant.expires - time.monotonic()) > 0:
            readers = [control, channel, client] if upgraded else [control]
            ready = select.select(readers, [], [], remaining)[0]
            if not ready or time.monotonic() >= grant.expires:
                return
            if control in ready:
                request = control.recv()
                if request == 'revoke':
                    return
                requested, token, origin, route = request
                if (upgraded or requested != grant or not secrets.compare_digest(token, secret)
                        or origin != grant.origin or route not in ('/', '/ws')):
                    control.send(b'denied')
                    continue
                try:
                    result = exchange(channel, route)
                except RejectedPage:
                    control.send(b'denied')
                    return  # Discard the channel, including any unread body.
                if time.monotonic() >= grant.expires:
                    return
                upgraded = route == '/ws'
                control.send(result)
            for source, target in ((client, channel), (channel, client)):
                if source in ready:
                    data = source.recv(4096)
                    if not data or time.monotonic() >= grant.expires:
                        return
                    target.sendall(data)


@dataclass
class Reviewer:
    grant: Grant
    token: bytes
    control: object
    stream: socket.socket
    process: multiprocessing.Process

    def request(self, route='/', *, grant=None, token=None, origin=None):
        self.control.send((
            self.grant if grant is None else grant,
            self.token if token is None else token,
            self.grant.origin if origin is None else origin,
            route,
        ))
        assert self.control.poll(2)
        return self.control.recv()

    def echo(self):
        data, mask = secrets.token_bytes(12), secrets.token_bytes(4)
        self.stream.sendall(bytes([130, 140]) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))
        assert self.stream.recv(14, socket.MSG_WAITALL) == bytes([130, 12]) + data

    def closed(self, status=0):
        assert self.stream.recv(1) == b''
        self.process.join(1)
        assert self.process.exitcode == status
        assert self.control.poll(1)
        try:
            self.control.recv()
        except EOFError:
            return
        raise AssertionError('control survived revocation')


@contextlib.contextmanager
def reviewer(channel, owner, review, duration=12):
    grant = Grant(owner, f'reviewer-{owner}', secrets.token_hex(12), 1, 'web', review,
                  time.monotonic() + duration)
    token = secrets.token_bytes(32)
    ctx = multiprocessing.get_context('spawn')
    control, controller_side = ctx.Pipe()
    stream, peer = socket.socketpair()
    stream.settimeout(4)
    process = ctx.Process(target=controller, args=(grant, token, controller_side, channel, peer))
    process.start()
    channel.close()
    controller_side.close()
    peer.close()
    try:
        with control, stream:
            yield Reviewer(grant, token, control, stream, process)
    finally:
        if process.is_alive():
            process.kill()
        process.join(2)


def inspect_review(root):
    assert os.getuid() != 0 and root.stat().st_uid == os.getuid() and not root.stat().st_mode & 0o077
    if not __debug__:
        raise SystemExit('Checks require Python assertions')
    example = Path(__file__).parent
    inspection = subprocess.check_output([
        sys.executable, '-I', example / 'inspect_pr.py', '--repo-id', '123', '--author-id', '765',
        '--number', '42', '--base', 'main',
    ], input=(example / 'request.json').read_bytes())
    return json.loads(inspection)['identity']


def main(root, kernel):
    review = inspect_review(root)
    with (guest(root, kernel, 'a') as one, guest(root, kernel, 'b') as two,
          reviewer(one, 'alice', review) as a, reviewer(two, 'bob', review, duration=3) as b):
        for change in [dict(owner='bob'), dict(reviewer=b.grant.reviewer), dict(run=b.grant.run),
                       dict(generation=2), dict(service='db'), dict(expires=time.monotonic() - 1),
                       dict(review=dict(review, repository_id=456)), dict(review=dict(review, head_sha='9' * 40))]:
            assert a.request(grant=replace(a.grant, **change)) == b'denied'
        assert a.request(token=b'') == b'denied'
        assert a.request(origin='') == b'denied'
        assert a.request(token=b.token) == b'denied'
        assert a.request(origin=b.grant.origin) == b'denied'
        for path in ('/_parcela/status', '/admin', 'http://127.0.0.1:32500/', '/?port=22'):
            assert a.request(path) == b'denied'
        print('PASS refused wrong owner, reviewer, token, origin, repository, commit, generation, service and expiry')
        assert a.request() == b'fixture a' and b.request() == b'fixture b'
        assert a.request('/ws') == b.request('/ws') == b'upgraded'
        a.echo()
        b.echo()
        print('PASS two offline guests, same port 32500, fixed HTTP and WebSocket echo, no credentials')
        print('PASS route processes cannot reach host loopback, management paths denied')
        start = time.monotonic()
        a.control.send('revoke')
        a.closed()
        assert time.monotonic() - start < 1
        b.echo()
        assert time.monotonic() < b.grant.expires
        b.closed()
        assert time.monotonic() >= b.grant.expires
        print('PASS revocation closed only its own stream, expiry closed the other')

    with guest(root, kernel, 'c') as three, reviewer(three, 'alice', review) as c:
        assert c.request(grant=a.grant) == b'denied'
        assert c.request(token=a.token) == b'denied'
        assert c.request(grant=a.grant, token=a.token) == b'denied'
        assert c.request() == b'fixture c' and c.request('/ws') == b'upgraded'
        c.echo()
        start = time.monotonic()
        c.process.kill()
        c.closed(-signal.SIGKILL)
        assert time.monotonic() - start < 1
        print('PASS previous grant and token independently denied after restart, controller SIGKILL closed the stream')


if __name__ == '__main__':
    main(Path(sys.argv[1]), sys.argv[2])
