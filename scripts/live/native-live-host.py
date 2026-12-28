"""Opt-in disposable dashboard proof. Never retries an enrollment or a lost acknowledgement."""
import argparse
from contextlib import contextmanager, nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import select
import shlex
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
import traceback

DISK = 192 << 20


def private(path, directory=False):
    m = path.lstat()
    assert m.st_uid == os.getuid()
    if directory:
        assert stat.S_ISDIR(m.st_mode) and stat.S_IMODE(m.st_mode) == 0o700
    else:
        assert stat.S_ISREG(m.st_mode) and m.st_nlink == 1 and stat.S_IMODE(m.st_mode) == 0o600
    return m


def read_key(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as f:
        m = os.fstat(fd)
        assert m.st_uid == os.getuid() and stat.S_ISREG(m.st_mode) and m.st_nlink == 1
        assert 27 <= m.st_size <= 524 and stat.S_IMODE(m.st_mode) in (0o400, 0o600)
        data = f.read(525)
    assert re.fullmatch(rb'tskey-auth-[a-zA-Z0-9_-]{16,512}\n?', data)
    return data.rstrip(b'\n').decode('ascii')


def pin(path, data, create):
    # The task's 0700 state directory is private to one test operator.
    # A digest on disk protects later runs from accidental substitution.
    digest = hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()
    if create:
        with path.open("x") as f:
            f.write(digest)
            f.flush()
            os.fsync(f.fileno())
    assert private(path).st_size == 64 and path.read_text() == digest
    return digest


def check_disk(opts, disk, fd, fresh):
    root = private(disk.parent, True)
    image = private(disk)
    assert image.st_size == DISK and os.path.samestat(image, os.fstat(fd))
    sealed = pin(disk.with_name("identity"),
                 [root.st_dev, root.st_ino, image.st_dev, image.st_ino], fresh)
    if fresh:
        opts.identity = sealed
    assert sealed == getattr(opts, 'identity', sealed)


@contextmanager
def boot(opts, mode):
    assert mode in ('install', 'reboot', 'retire')
    build = opts.build.absolute()
    private(build, True)
    for item in ('kernel', 'initrd'):
        assert private(build / item).st_size > 0
    state = opts.state.absolute()
    disk = state / 'disk'
    if mode == 'install':
        state.mkdir(mode=0o700)
        with disk.open('xb') as f:
            f.truncate(DISK)
    with os.fdopen(os.open(disk, os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK), "r+b") as image:
        check_disk(opts, disk, image.fileno(), mode == 'install')
        with machine(build, state, mode, image.fileno()) as controller:
            yield controller


def guest_reply(reader, expected):
    # The stage comes from the host. Never log a guest frame, even on failure.
    failure = 'reply_unavailable'
    try:
        line = reader.readline(16384)
        if not line:
            raise EOFError()
        failure = 'invalid_reply'
        data = json.loads(line)
        action = data.pop('action')
        if expected == 'private' and action == 'dashboard_timeout':
            failure = 'dashboard_timeout unknown'
            for reason in ('edge_unavailable', 'private_device_unavailable', 'certificate_unavailable',
                           'private_agent_unavailable', 'dashboard_missing', 'url_mismatch'):
                if data == {'reason': reason}:
                    failure = 'dashboard_timeout ' + reason
                    break
        assert action == expected
    except Exception as error:
        if isinstance(error, TimeoutError):
            failure = 'reply_timeout'
        print('FAIL guest', expected, failure, file=sys.stderr)
        raise
    print('PASS guest', expected, flush=True)
    return data


@contextmanager
def machine(build, state, mode, disk):
    parent, child = socket.socketpair()
    parent.settimeout(195)
    kernel = ('console=ttyS0 quiet panic=1 parcelavm parcelalive systemd.firstboot=no '
              'systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no')
    # Reuse the original private disk. Retirement must be able to
    # reach a pending uninstall without requesting enrollment first.
    if mode == 'retire':
        kernel += ' parcelaretire'
    serial = 'install' if mode == 'install' else 'reboot'
    args = [
        'qemu-system-x86_64', '-nodefaults', '-display', 'none', '-serial', 'stdio', '-no-reboot',
        '-machine', 'accel=kvm', '-cpu', 'host', '-m', '3072', '-smp', '3',
        '-kernel', str(build / 'kernel'), '-initrd', str(build / 'initrd'), '-append', kernel,
        '-drive', f'file=/proc/self/fd/{disk},format=raw,if=none,id=vd',
        '-device', 'virtio-blk-pci,drive=vd,serial=device-' + serial,
        '-netdev', 'user,id=net,ipv6=off', '-device', 'virtio-net-pci,netdev=net,mac=52:54:00:97:00:11',
        '-chardev', 'socket,id=rpc,fd=' + str(child.fileno()), '-device', 'virtio-serial-pci',
        '-device', 'virtserialport,chardev=rpc,name=parcela.test-control',
    ]
    with parent, child, tempfile.TemporaryFile(dir=state) as log:
        proc = subprocess.Popen(args, pass_fds=(child.fileno(), disk), cwd=state,
                                env={'PATH': os.environ['PATH'], 'HOME': str(state)},
                                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
        child.close()
        try:
            with parent.makefile('rb') as reader:
                def send(action, **values):
                    parent.sendall(json.dumps({'action': action, **values}).encode() + b'\n')

                def receive(expected):
                    return guest_reply(reader, expected)

                receive('preflight')
                yield send, receive
            assert proc.wait(timeout=50) == 0
            log.seek(0)
            assert b'PARCELA-LIVE-COMPLETE' in log.read(1 << 20)
            print('PASS guest clean shutdown', flush=True)
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


# Query the independent client's own status without exporting unrelated
# peer records, hostnames or addresses. No host Tailscale mutations.
STATUS = r"""
import json, subprocess, sys
client = '/Applications/Tailscale.app/Contents/MacOS/Tailscale'
s = json.loads(subprocess.check_output([client, 'status', '--json'], timeout=10))
assert s['BackendState'] == 'Running'
me = s['Self']
assert me['Online'] and not me.get('Tags') and me['ID'] and me['UserID']
net = s['CurrentTailnet']
answer = dict(name=net['Name'], stable=net['StableID'], node=me['ID'], user=me['UserID'])
node, tag = json.load(sys.stdin)
for p in (s.get('Peer') or {}).values():
    if tag and tag in (p.get('Tags') or ()):
        # A dedicated tag starts unused. This client must see no other
        # device with the same grant, including before enrollment.
        assert node and p['ID'] == node
    if node and p['ID'] == node:
        assert 'match' not in answer
        answer['match'] = dict(host=p['DNSName'].rstrip('.'), tags=p.get('Tags'), ips=p['TailscaleIPs'])
print(json.dumps(answer))
"""


def ssh(opts, cmd):
    return ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
            '-oConnectTimeout=6', '-oServerAliveInterval=8', '-oServerAliveCountMax=3', opts.client, cmd]


def status(opts, node=None):
    cmd = '/usr/bin/python3 -I -S -c ' + shlex.quote(STATUS)
    result = subprocess.run(ssh(opts, cmd), input=json.dumps([node, opts.tag]).encode(), capture_output=True, timeout=20)
    assert result.returncode == 0
    data = json.loads(result.stdout)
    assert data['name'] == opts.tailnet and data['stable']
    return data


def verify_receipt(opts, me, receipt):
    name, device = receipt['name'], receipt['device']
    assert re.fullmatch(r'parcela-[a-z2-7]{16}', name)
    host = device['fqdn']
    assert re.fullmatch(re.escape(name) + r'(-[0-9]+)?[.][a-z0-9.-]+[.]ts[.]net', host)
    assert me['stable'] == device['tailnet'] and device['node'] != me['node'] and device['ips']
    deadline = time.monotonic() + 60
    while True:
        data = status(opts, device['node'])
        match = data.pop('match', None)
        assert data == me
        if match is not None:
            assert match['tags'] == [opts.tag] and match['host'] == host
            assert sorted(match['ips']) == sorted(device['ips'])
            return
        assert time.monotonic() < deadline
        time.sleep(2)


@contextmanager
def browser(opts):
    cmd = ('set -eu; ulimit -c 0; cd ' + shlex.quote(opts.client_dir) +
           '; export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"; '
           'exec node native-live-browser.mjs --private-vm')
    proc = subprocess.Popen(ssh(opts, cmd), stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def reply():
        assert select.select([proc.stdout], [], [], 45)[0]
        return json.loads(proc.stdout.readline(256))

    def step(action, **values):
        proc.stdin.write(json.dumps({'action': action, **values}).encode() + b'\n')
        proc.stdin.flush()
        if action == 'end':
            return
        result = reply()
        if action == 'pair':
            assert isinstance(result, str) and re.fullmatch(r'[a-zA-Z0-9 -]{4,32}', result)
            return result
        assert result == 'ok'
        print('PASS Brave', action, flush=True)

    try:
        assert reply() == 'ready'
        print('PASS isolated Brave profile', flush=True)
        yield step
        step('end')
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        proc.stdout.close()
    assert proc.returncode == 0


def exercise(opts, step, me):
    # Only attempt automatic retirement if THIS invocation has just
    # submitted a key. An existing disk belongs to an earlier run.
    submitted = False
    receipt = None
    try:
        for mode in ('install', 'reboot'):
            with boot(opts, mode) as (send, receive):
                if mode == 'install':
                    receive('local')
                    key = read_key(opts.key_file)
                    submitted = True
                    opts.retirement = 'unconfirmed'
                    send('install', key=key)
                    del key
                current = receive('receipt')['receipt']
                if receipt is not None and receipt != current:
                    # A different device must never be signed out, either.
                    submitted = False
                    raise RuntimeError("device changed")
                pin(opts.state / 'receipt', current, mode == 'install')
                # Never enable HTTPS for an unconfirmed device.
                verify_receipt(opts, me, current)
                receipt = current
                send('policy', confirmed=receipt, node=me['node'], user=me['user'])
                receive('private')
                if mode == 'install':
                    step('connect', host=receipt['device']['fqdn'])
                    for action, result in [('reject', 'declined'), ('pair', 'approved')]:
                        send(action)
                        invitation = receive('invitation')['invitation']
                        send('compare', code=step('pair', invitation=invitation))
                        receive(result)
                        step('reject' if action == 'reject' else 'approved')
                    step('logout')
                    step('fresh')
                    step('open')
                    for action, result in [('up', 'running'), ('down', 'stopped')]:
                        step(action)
                        send(result)
                        receive(result)
                    step('park')
                    send('reboot')
                    receive('reboot')
                else:
                    step('denied')
                    step('bookmark')
                    step('park')
                    send('revoke')
                    receive('revoked')
                    step('denied')
                    step('reject')
                    send('logout')
                    receive('signed_out')
                    submitted = False
                    opts.retirement = 'signed_out'
    finally:
        if submitted:
            # A lost response is never an excuse for another enrollment,
            # an external removal attestation or a successful test receipt.
            retire(opts)


def retire(opts):
    opts.retirement = 'unconfirmed'
    with boot(opts, 'retire') as (send, receive):
        receipt = receive('retirement')['receipt']
        expected = opts.state / 'receipt'
        if expected.exists():
            pin(expected, receipt, False)
        send('retire')
        result = receive('retired')
        assert result['outcome'] in ('unenrolled', 'signed_out')
        opts.retirement = result['outcome']
        print('PASS guest', opts.retirement, flush=True)


def arguments():
    if not __debug__ or not os.getuid() or not sys.flags.isolated or not sys.flags.no_site:
        raise SystemExit('Requires a non-root, isolated python3 -I -S process with checks enabled')
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['preflight', 'enroll', 'retire'])
    parser.add_argument('build', type=Path)
    parser.add_argument('state', type=Path)
    parser.add_argument('--client')
    parser.add_argument('--client-dir')
    parser.add_argument('--tailnet')
    parser.add_argument('--tag')
    parser.add_argument('--key-file', type=Path, help="one-off, restricted, non-ephemeral test auth key")
    parser.add_argument('--acknowledge-public-name', action='store_true',
                        help="allow issuance of a publicly logged random HTTPS name for this test VM")
    opts = parser.parse_args()
    if opts.acknowledge_public_name != (opts.action == 'enroll'):
        parser.error("only enroll requires --acknowledge-public-name")
    return opts


def main(opts):
    if opts.action == 'retire':
        assert not any((opts.key_file, opts.client, opts.client_dir, opts.tag, opts.tailnet))
        return retire(opts)
    if opts.client or opts.client_dir or opts.tailnet or opts.action == 'enroll':
        assert re.fullmatch('[a-zA-Z0-9][a-zA-Z0-9_.-]*', opts.client)
        assert re.fullmatch('/private/tmp/parcela-[a-zA-Z0-9.-]+/private-browser', opts.client_dir)
        assert opts.tailnet
        me = status(opts)
    if opts.action == 'enroll':
        assert opts.key_file and re.fullmatch('tag:[a-z][a-z0-9-]+', opts.tag)
        with browser(opts) as step:
            exercise(opts, step, me)
        return
    assert not opts.key_file and not opts.tag
    with browser(opts) if opts.client else nullcontext():
        with boot(opts, 'install') as (send, receive):
            receive('local')
            send('install')
        retire(opts)


def interrupt(signum, _frame):
    signal.signal(signum, signal.SIG_IGN)
    raise InterruptedError()


def report_failure(opts, error):
    lines = [f.lineno for f in traceback.extract_tb(error.__traceback__) if f.filename == __file__]
    print('Proof stopped in native-live-host.py', lines, file=sys.stderr)
    outcome = getattr(opts, 'retirement', None)
    if outcome == 'signed_out':
        print('Guest sign-out confirmed. Verify the external device record separately.', file=sys.stderr)
    elif outcome == 'unenrolled':
        print('Guest uninstall confirmed without enrollment.', file=sys.stderr)
    elif outcome == 'unconfirmed':
        print('Guest retirement unconfirmed. Preserve the private disk. '
              'Reconcile the existing device before any new enrollment.', file=sys.stderr)


if __name__ == '__main__':
    for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, interrupt)
    opts = None
    try:
        opts = arguments()
        main(opts)
    except Exception as error:
        report_failure(opts, error)
        raise SystemExit(1)
