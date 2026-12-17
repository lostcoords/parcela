#!/usr/bin/python3 -I
"""Runs inside a RAM-only KVM guest. No Git metadata or host credentials."""
import os
from pathlib import Path
import resource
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


def pixels(path):
    # Never ask the dashboard or proxy to parse a guest image format.
    png = path.read_bytes()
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
        for x in range(stride):
            left = row[x - channels] if x >= channels else 0
            up = previous[x]
            corner = previous[x - channels] if x >= channels else 0
            if mode == 4:
                prediction = left + up - corner
                delta = [abs(prediction - v) for v in (left, up, corner)]
                adjust = (left, up, corner)[delta.index(min(delta))]
            else:
                adjust = (0, left, up, (left + up) // 2)[mode]
            row[x] = (row[x] + adjust) & 255
        for channel in range(3):
            rgba[y * WIDTH * 4 + channel:(y + 1) * WIDTH * 4:4] = row[channel::channels]
        previous = row
    return rgba


def render():
    subprocess.run(['/usr/lib/chromium/chromium', '--headless', '--disable-gpu',
                    '--no-first-run', '--disable-background-networking',
                    '--user-data-dir=/home/browser/profile', '--window-size=960,600',
                    '--screenshot=/home/browser/page.png', 'http://127.0.0.1:32500/'],
                   check=True, timeout=18)
    data = memoryview(pixels(BROWSER / 'page.png'))
    with PORT.open('wb', buffering=0) as out:
        while data:
            n = out.write(data)
            if not n:
                raise RuntimeError('channel closed')
            data = data[n:]
    time.sleep(.25)


def main():
    if sys.argv[0] != '/check' or 'parcelareview' not in Path('/proc/cmdline').read_text().split():
        raise SystemExit('only inside the review guest')
    if os.geteuid() == 1501:
        unpack()
        subprocess.run(['parcela', 'config', 'set', 'badge', 'false'], check=True)
        subprocess.run(['parcela', 'up', '--primary', '--no-share', '--detach', '--backend-port', '32500'],
                       check=True, timeout=30)
        return
    if os.geteuid() == 1502:
        return render()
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
