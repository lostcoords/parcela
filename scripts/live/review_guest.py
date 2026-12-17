#!/usr/bin/python3 -I
"""Runs inside a RAM-only KVM guest. No Git metadata or host credentials."""
import base64
import json
import os
from pathlib import Path
import resource
import signal
import struct
import subprocess
import sys
import time
import zlib

PORT = Path('/dev/vport0p1')
CHECKOUT = Path('/home/project')
BROWSER = Path('/home/browser')
WIDTH, HEIGHT = 960, 600


def unpack():
    # Drop privileges before interpreting even the first path. The host
    # transfers one opaque file regardless of the number of entries.
    data = memoryview(Path('/review.bundle').read_bytes())
    if bytes(data[:9]) != b'PARCELA1\n':
        raise ValueError('unknown bundle version')
    data = data[9:]
    while data:
        name_size, size, executable = struct.unpack('>IIB', data[:9])
        data = data[9:]
        if len(data) < name_size + size or executable not in (0, 1):
            raise ValueError('bad file')
        name = bytes(data[:name_size]).decode()
        if any(part in ('', '.', '..', '.git', '.jj') for part in name.split('/')):
            raise ValueError('bad path')
        dest = CHECKOUT / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open('xb') as out:
            out.write(data[name_size:name_size + size])
        dest.chmod(0o700 if executable else 0o600)
        data = data[name_size + size:]


def pixels(png):
    # Never ask the dashboard or proxy to parse a guest image format.
    if not png.startswith(b'\x89PNG\r\n\x1a\n'):
        raise ValueError('expected PNG')
    width, height, depth, kind, comp, filt, interlace = struct.unpack('>IIBBBBB', png[16:29])
    if (width, height, depth, comp, filt, interlace) != (WIDTH, HEIGHT, 8, 0, 0, 0) or kind not in (2, 6):
        raise ValueError('unexpected screenshot layout')
    encoded = bytearray()
    index = 8
    while index < len(png):
        length, chunk = struct.unpack('>I4s', png[index:index + 8])
        if chunk == b'IDAT':
            encoded.extend(png[index + 8:index + 8 + length])
        index += length + 12
    channels = 3 if kind == 2 else 4
    stride = WIDTH * channels
    raw = zlib.decompressobj().decompress(encoded, (stride + 1) * HEIGHT + 1)
    if len(raw) != (stride + 1) * HEIGHT:
        raise ValueError('wrong screenshot size')
    previous = bytearray(stride)
    rgba = bytearray(b'\xff' * (WIDTH * HEIGHT * 4))
    for y in range(HEIGHT):
        index = y * (stride + 1)
        mode = raw[index]
        row = bytearray(raw[index + 1:index + stride + 1])
        if mode > 4:
            raise ValueError('unknown PNG filter')
        if mode == 2:  # Chromium's fast encoder usually uses the Up filter.
            row = bytearray((v + p) & 255 for v, p in zip(row, previous))
        elif mode:
            for x in range(stride):
                left = row[x - channels] if x >= channels else 0
                up = previous[x]
                corner = previous[x - channels] if x >= channels else 0
                if mode == 4:
                    prediction = left + up - corner
                    delta = [abs(prediction - v) for v in (left, up, corner)]
                    adjust = (left, up, corner)[delta.index(min(delta))]
                else:
                    adjust = left if mode == 1 else (left + up) // 2
                row[x] = (row[x] + adjust) & 255
        for channel in range(3):
            rgba[y * WIDTH * 4 + channel:(y + 1) * WIDTH * 4:4] = row[channel::channels]
        previous = row
    return rgba


def send_frame(port, rgba):
    data = memoryview(rgba)
    while data:
        n = port.write(data)
        if not n:
            raise RuntimeError('channel closed')
        data = data[n:]


CHROMIUM = ['/usr/lib/chromium/chromium', '--headless', '--disable-gpu',
            '--no-first-run', '--disable-background-networking',
            f'--user-data-dir={BROWSER}/profile', '--window-size=960,600']
URL = 'http://127.0.0.1:32500/'


def render():
    subprocess.run([*CHROMIUM, '--screenshot=/home/browser/page.png', URL],
                   check=True, timeout=18)
    with PORT.open('wb', buffering=0) as out:
        send_frame(out, pixels((BROWSER / 'page.png').read_bytes()))
    time.sleep(.25)


class Browser:
    """One CDP session inside the guest. No debugging socket or script evaluation."""

    def __init__(self, commands, responses):
        self.commands = commands
        self.responses = responses
        self.pending = bytearray()
        self.sequence = 0
        self.session = None

    def receive(self):
        # CDP pipe messages are NUL separated. Bound even unsolicited events.
        while True:
            end = self.pending.find(0)
            if end >= 0:
                message = json.loads(self.pending[:end])
                del self.pending[:end + 1]
                return message
            remaining = 5 * 1024 * 1024 - len(self.pending)
            if remaining <= 0:
                raise ValueError('oversized browser message')
            chunk = self.responses.read1(min(65536, remaining))
            if not chunk:
                raise EOFError('browser exited')
            self.pending.extend(chunk)

    def call(self, method, **params):
        self.sequence += 1
        request = dict(id=self.sequence, method=method, params=params)
        if self.session:
            request['sessionId'] = self.session
        self.commands.write(json.dumps(request).encode() + b'\0')
        self.commands.flush()
        while True:
            message = self.receive()
            if message.get('id') == self.sequence:
                return message['result']

    def open(self):
        target = self.call('Target.createTarget', url='about:blank')
        self.session = self.call('Target.attachToTarget', targetId=target['targetId'], flatten=True)['sessionId']
        self.call('Emulation.setDeviceMetricsOverride', width=WIDTH, height=HEIGHT, deviceScaleFactor=1, mobile=False)
        self.call('Page.enable')
        self.call('Page.setLifecycleEventsEnabled', enabled=True)
        nav = self.call('Page.navigate', url=URL)
        if 'errorText' in nav:
            raise RuntimeError('navigation failed')
        while True:
            event = self.receive()
            if event.get('method') == 'Page.lifecycleEvent' and event.get('sessionId') == self.session:
                params = event['params']
                if params['name'] == 'load' and params['loaderId'] == nav['loaderId']:
                    return

    def frame(self):
        time.sleep(.15)
        result = self.call('Page.captureScreenshot', format='png', optimizeForSpeed=True)
        return pixels(base64.b64decode(result['data'], validate=True))

    def action(self, command):
        op, x, y = struct.unpack('>BHH', command)
        if op in (1, 2, 3) and x < WIDTH and y < HEIGHT:
            if op == 1:
                for kind in ('mousePressed', 'mouseReleased'):
                    self.call('Input.dispatchMouseEvent', type=kind, x=x, y=y, button='left', clickCount=1)
            else:
                self.call('Input.dispatchMouseEvent', type='mouseWheel', x=x, y=y,
                          deltaX=0, deltaY=350 if op == 2 else -350)
        elif op == 4 and 32 <= x <= 126 and y == 0:
            self.call('Input.insertText', text=chr(x))
        elif op in (5, 6, 7) and x == y == 0:
            key, code = {5: ('Enter', 13), 6: ('Backspace', 8), 7: ('Tab', 9)}[op]
            for kind in ('keyDown', 'keyUp'):
                self.call('Input.dispatchKeyEvent', type=kind, key=key, code=key,
                          windowsVirtualKeyCode=code, text='\r' if kind == 'keyDown' and op == 5 else '')
        elif op == 8 and x == y == 0:
            self.call('Page.reload')
        elif (op, x, y) != (0, 0, 0):
            raise ValueError('invalid review input')


def interact(port, browser):
    signal.alarm(25)
    try:
        browser.open()
        while True:
            send_frame(port, browser.frame())
            # One deadline for the entire command, even on partial reads.
            signal.alarm(90)
            command = bytearray()
            while len(command) < 5:
                chunk = port.read(5 - len(command))
                if not chunk:
                    return
                command.extend(chunk)
            signal.alarm(25)
            browser.action(command)
    finally:
        signal.alarm(0)


def interactive():
    def timeout(_signum, _frame):
        raise TimeoutError('review session timed out')

    signal.signal(signal.SIGALRM, timeout)
    # Chromium expects the read and write ends on descriptors 3 and 4.
    # Other pipe ends and the review channel are close-on-exec by default.
    reader, commands = os.pipe()
    responses, writer = os.pipe()
    with os.fdopen(commands, 'wb') as send, os.fdopen(responses, 'rb') as receive:
        try:
            pid = os.posix_spawn(CHROMIUM[0], [*CHROMIUM, '--remote-debugging-pipe', 'about:blank'],
                                 os.environ, file_actions=[(os.POSIX_SPAWN_DUP2, reader, 3),
                                                          (os.POSIX_SPAWN_DUP2, writer, 4)])
        finally:
            os.close(reader)
            os.close(writer)
        try:
            with PORT.open('r+b', buffering=0) as port:
                interact(port, Browser(send, receive))
        finally:
            os.kill(pid, signal.SIGTERM)
            os.waitpid(pid, 0)


def main():
    markers = Path('/proc/cmdline').read_text().split()
    if sys.argv[0] != '/check' or 'parcelareview' not in markers:
        raise SystemExit('only inside the review guest')
    if os.geteuid() == 1501:
        unpack()
        subprocess.run(['parcela', 'config', 'set', 'badge', 'false'], check=True)
        subprocess.run(['parcela', 'up', '--primary', '--no-share', '--detach', '--backend-port', '32500'],
                       check=True, timeout=30)
        return
    if os.geteuid() == 1502:
        return interactive() if 'parcelainteractive' in markers else render()
    if os.geteuid() != 0 or os.getppid() != 1 or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('invalid guest isolation')
    subprocess.run(['ip', 'link', 'set', 'lo', 'up'], check=True)
    for path in ('/var/log', '/var/tmp', '/var/lib'):
        Path(path).mkdir(parents=True, exist_ok=True)
    subprocess.run(['mount', '-t', 'tmpfs', '-o', 'size=256M,nr_inodes=16384', 'tmpfs', '/home'], check=True)
    for uid, home in [(1501, CHECKOUT), (1502, BROWSER)]:
        subprocess.run(['useradd', '-u', str(uid), '-d', str(home), '-M', home.name], check=True)
        home.mkdir(mode=0o700)
        os.chown(home, uid, uid)
    os.chmod(PORT, 0o600)
    os.chown(PORT, 1502, 1502)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    for uid, home in [(1501, CHECKOUT), (1502, BROWSER)]:
        subprocess.run(['/usr/bin/setpriv', '--no-new-privs', '--clear-groups',
                        '--reuid', str(uid), '--regid', str(uid), 'prlimit', '--nproc=128:128', '--', '/check'],
                       cwd=home, check=True, env=dict(
                           PATH='/usr/local/bin:/usr/bin', HOME=str(home), USER=home.name,
                           PARCELA_NO_TRUST='1', PARCELA_NO_UPDATE='1', DO_NOT_TRACK='1',
                           PARCELA_HTTPS_PORT='32443'))


if __name__ == '__main__':
    main()
