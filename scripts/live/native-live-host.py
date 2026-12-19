"""Opt-in disposable dashboard proof. Never retries an enrollment or a lost acknowledgement."""
import argparse
from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import re
import resource
import select
import shlex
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


@contextmanager
def boot(opts, mode):
    assert mode in ('install', 'reboot')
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
    private(state, True)
    assert private(disk).st_size == DISK
    parent, child = socket.socketpair()
    parent.settimeout(195)
    kernel = ('console=ttyS0 quiet panic=1 parcelavm parcelalive systemd.firstboot=no '
              'systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no')
    args = [
        'qemu-system-x86_64', '-nodefaults', '-display', 'none', '-serial', 'stdio', '-no-reboot',
        '-machine', 'accel=kvm', '-cpu', 'host', '-m', '3072', '-smp', '3',
        '-kernel', str(build / 'kernel'), '-initrd', str(build / 'initrd'), '-append', kernel,
        '-drive', 'file=disk,format=raw,if=none,id=vd',
        '-device', 'virtio-blk-pci,drive=vd,serial=device-' + mode,
        '-netdev', 'user,id=net,ipv6=off', '-device', 'virtio-net-pci,netdev=net,mac=52:54:00:97:00:11',
        '-chardev', 'socket,id=rpc,fd=' + str(child.fileno()), '-device', 'virtio-serial-pci',
        '-device', 'virtserialport,chardev=rpc,name=parcela.test-control',
    ]
    with parent, child, tempfile.TemporaryFile(dir=state) as log:
        proc = subprocess.Popen(args, pass_fds=(child.fileno(),), cwd=state,
                                env={'PATH': os.environ['PATH'], 'HOME': str(state)},
                                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
        child.close()
        try:
            with parent.makefile('rb') as reader:
                def send(action, **values):
                    parent.sendall(json.dumps({'action': action, **values}).encode() + b'\n')

                def receive(expected):
                    data = json.loads(reader.readline(16384))
                    assert data.pop('action') == expected
                    print('PASS guest', expected, flush=True)
                    return data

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
node = json.load(sys.stdin)
if node:
    for p in (s.get('Peer') or {}).values():
        if p['ID'] == node:
            assert 'match' not in answer
            answer['match'] = dict(host=p['DNSName'].rstrip('.'), tags=p.get('Tags'), ips=p['TailscaleIPs'])
print(json.dumps(answer))
"""


def ssh(opts, cmd):
    return ['ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
            '-oConnectTimeout=6', '-oServerAliveInterval=8', '-oServerAliveCountMax=3', opts.client, cmd]


def status(opts, node=None):
    cmd = '/usr/bin/python3 -I -S -c ' + shlex.quote(STATUS)
    result = subprocess.run(ssh(opts, cmd), input=json.dumps(node).encode(), capture_output=True, timeout=20)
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
        print('PASS isolated Brave and virtual authenticator', flush=True)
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
                    send('install', key=key)
                    del key
                current = receive('receipt')['receipt']
                assert receipt is None or receipt == current
                # Never enable HTTPS for an unconfirmed device.
                verify_receipt(opts, me, current)
                receipt = current
                send('policy', confirmed=receipt, node=me['node'], user=me['user'])
                receive('private')
                if mode == 'install':
                    step('connect', host=receipt['device']['fqdn'])
                    for action, result in [('reject', 'declined'), ('pair', 'approved')]:
                        send(action)
                        receive('invitation')
                        send('compare', code=step('pair'))
                        receive(result)
                        step('rejected' if action == 'reject' else 'login')
                    for action, result in [('up', 'running'), ('down', 'stopped')]:
                        step(action)
                        send(result)
                        receive(result)
                    send('reboot')
                    receive('reboot')
                else:
                    step('denied')
                    step('login')
                    send('revoke')
                    receive('revoked')
                    step('denied')
                    step('rejected')
                    send('logout')
                    receive('signed_out')
                    submitted = False
    finally:
        if submitted:
            # A lost response is never an excuse for another enrollment,
            # an external removal attestation or a successful test receipt.
            retire(opts)


def retire(opts):
    with boot(opts, 'reboot') as (send, receive):
        receipt = receive('receipt')['receipt']
        send('policy')
        receive('unenrolled' if receipt['name'] is None else 'signed_out')


def main():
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
    parser.add_argument('--key-file', type=Path)
    opts = parser.parse_args()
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


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        # Keep sensitive values and exception messages out of output.
        sites = [(Path(f.filename).name, f.lineno) for f in traceback.extract_tb(error.__traceback__)]
        print('Proof stopped', type(error).__name__, sites, file=sys.stderr)
        print('Preserve the private disk. Reconcile the existing device before any new enrollment.', file=sys.stderr)
        raise SystemExit(1)
