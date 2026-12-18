"""Isolated Caddy, Avahi and tailscale CLI integration. Run with scripts/check-sharing."""
from http.server import BaseHTTPRequestHandler
import http.client
import json
from pathlib import Path
import socket
import ssl
import os
import shutil
import signal
import socketserver
import subprocess
import threading
import uuid

from live.common import Live, SERVICE, listening, wait_for
from live.sharing import lan_fetch

IP = '192.168.5.10'
TAIL = 'fixture.example.ts.net'
OTHER = {'TCP': {'443': {'HTTPS': True}}, 'Web': {
    f'{TAIL}:443': {'Handlers': {'/': {'Proxy': 'http://127.0.0.1:33000'}}}}}
MANIFEST = f'''version: 1
project: shop
services:
  web:
    command: python3 {SERVICE}
    http:
      healthcheck: /ready
'''


class LocalAPI(BaseHTTPRequestHandler):
    """Stand in for tailscaled only. The real CLI owns the foreground watch.
    Drop its mapping when its socket closes, including on abrupt process death.
    """
    def log_message(self, *_):
        pass

    def reply(self, body):
        self.send_response(200)
        self.end_headers()
        self.wfile.write((json.dumps(body) + '\n').encode())

    def do_GET(self):
        if self.path.startswith('/localapi/v0/status'):
            self.reply({'CurrentTailnet': {'MagicDNSSuffix': 'example.ts.net', 'MagicDNSEnabled': True},
                        'BackendState': 'Running', 'CertDomains': [TAIL],
                        'Self': {'ID': self.server.node, 'DNSName': TAIL + '.', 'Capabilities': ['https://tailscale.com/cap/https']}})
        elif self.path == '/localapi/v0/serve-config':
            self.reply(self.server.config)
        elif self.path.startswith('/localapi/v0/watch-ipn-bus'):
            session = uuid.uuid4().hex
            self.reply({'SessionID': session})
            try:
                self.rfile.read(1)
            finally:
                self.server.config.get('Foreground', {}).pop(session, None)
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path == '/localapi/v0/query-feature?feature=serve':
            self.reply({'Complete': True})
        elif self.path == '/localapi/v0/serve-config':
            if self.headers.get('Transfer-Encoding') == 'chunked':
                data = bytearray()
                while size := int(self.rfile.readline(), 16):
                    data.extend(self.rfile.read(size))
                    self.rfile.readline()
                self.rfile.readline()
            else:
                data = self.rfile.read(int(self.headers['Content-Length']))
            self.server.config = json.loads(data)
            self.reply({})
        else:
            self.send_error(404)


def mappings():
    value = json.loads(subprocess.check_output(['tailscale', 'serve', 'status', '--json'], timeout=5))
    foreground = value.pop('Foreground', {})
    assert value == OTHER, value
    return list(foreground.values())


def target():
    entries = mappings()
    if not entries:
        return None
    entry, = entries
    path = entry['Web'][f'{TAIL}:8443']['Handlers']['/']['Proxy']
    assert path.startswith('unix:/'), entry
    return Path(path.removeprefix('unix:'))


def serve(path, route='/', host=TAIL, port=8443):
    """Replay tailscaled's upstream hop into the real Caddy socket."""
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(3)
        stream.connect(str(path))
        # tailscale v1.104.2 ipn/ipnlocal/serve.go uses localhost for
        # Unix sockets, and sends the original authority in X-Forwarded-Host.
        headers = (f'Host: localhost\r\nX-Forwarded-Host: {host}:{port}\r\nX-Forwarded-Proto: https\r\n'
                   'X-Forwarded-For: 100.100.1.2\r\n'
                   'Cookie: theme=blue; __Host-parcela_device=private; parcela_device=secret; app=kept\r\n')
        if route == '/ws':
            headers += ('Connection: Upgrade\r\nUpgrade: websocket\r\n'
                        'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n')
        stream.sendall(f'GET {route} HTTP/1.1\r\n{headers}\r\n'.encode())
        with http.client.HTTPResponse(stream) as response:
            response.begin()
            return response.status, response.read()


def withdrawn(socket_path):
    try:
        return serve(socket_path)[0] == 503
    except (FileNotFoundError, ConnectionRefusedError):
        return True


def resolve(name):
    result = subprocess.run(['avahi-resolve', '-4', '-n', name], capture_output=True, text=True, timeout=8)
    if not result.stdout:
        assert 'Timeout' in result.stderr, result.stderr
        return False
    assert result.returncode == 0 and result.stdout.split() == [name, IP], result
    return True


def check(live, source, mode, revoked, daemon):
    owner = live.spawn(source, 'up', '--primary', '--lan-ip', IP, '--tailscale')

    def ready():
        status = live.json(source, 'status', '--current')
        return status.get('state') == 'ready' and status

    status = wait_for(ready, [live.proxy, owner])
    endpoint = status['recorded_session']['endpoints'][0]
    port = endpoint['backend_port']
    live.ports.append(port)
    path = wait_for(target, [live.proxy, owner])
    expected = mappings()
    wait_for(lambda: serve(path)[0] == 200, [live.proxy, owner])
    assert status['live']['tailscale_published']
    assert path.is_socket() and path.stat().st_mode & 0o077 == 0
    assert path.parent.stat().st_mode & 0o077 == 0
    assert serve(path, host='parcela-dashboard.localhost')[0] == 503
    assert serve(path, port=443)[0] == 503
    assert serve(path, '/ws')[0] == 101
    # Management endpoints on this host must reach the app, never Parcela.
    assert json.loads(serve(path, '/_parcela/status')[1])['pid'] == json.loads(serve(path)[1])['pid']
    headers = json.loads(serve(path)[1])['headers']
    assert headers['Host'] == f'{TAIL}:8443' and headers['X-Forwarded-Proto'] == 'https', headers
    assert headers['X-Forwarded-Host'] == headers['Host'], headers
    assert '100.100.1.2' in headers['X-Forwarded-For'], headers
    assert headers['Cookie'] == 'theme=blue; app=kept', headers
    wait_for(lambda: resolve('shop.local'), [live.proxy, owner])
    wait_for(lambda: live.json(source,'status','--current')['live']['lan_published'], [live.proxy, owner])

    def visit(cookie=''):
        return lan_fetch(live, IP, 'shop.local', cookie)

    def crash_owner():
        owner.kill()
        owner.wait(timeout=5)
        assert live.json(source, 'status', '--current')['state'] == 'interrupted'
        wait_for(lambda: withdrawn(path), [live.proxy])
        assert mappings() == expected

    if revoked:
        assert visit(revoked)[0] == 403
    code, head, _ = lan_fetch(live, IP, 'shop.local', 'Sec-Fetch-Dest: document\r\n')
    assert code == 403
    cookie = next(h.split(': ', 1)[1].split(';')[0] for h in head.splitlines() if h.lower().startswith('set-cookie:'))
    paired = f'Sec-Fetch-Dest: image\r\nCookie: {cookie}\r\n'
    device, = [d for d in live.json(source, 'devices')['devices'] if d['standing'] == 'pending']
    live.cli(source, 'devices', 'approve', device['id'])
    assert visit(paired)[0] == 200

    if mode == 'recovered':
        crash_owner()
        denied = live.cli(source, 'up', '--detach', check=False)
        assert denied.returncode and 'different sharing settings' in denied.stderr, denied
        flags = ('up', '--detach', '--lan-ip', IP, '--tailscale')
        daemon.node = 'different-node'
        denied = live.cli(source, *flags, check=False)
        assert denied.returncode and 'Tailscale node changed' in denied.stderr, denied
        assert withdrawn(path)
        daemon.node = 'node-fixture'
        recovered = live.json(source, *flags)
        assert recovered['recovered'] and recovered['live']['state'] == 'ready', recovered
        wait_for(lambda: visit(paired)[0] == 200, [live.proxy])
        assert mappings() == expected and resolve('shop.local')
        wait_for(lambda: serve(path)[0] == 200, [live.proxy])

        # The adopted publishers are no longer children of this owner. Confirm
        # both are replaced after a crash without duplicating the app.
        publishers = {'parcela-lan-web', 'parcela-tailscale-web'}

        def pids(status):
            return {p['name']: p['pid'] for p in status['processes'] if p.get('pid')}

        before = pids(status)
        assert before == pids(wait_for(ready, [live.proxy]))
        for name in publishers:
            pid = before[name]
            assert pid > 1 and os.getpgid(pid) == pid
            os.killpg(pid, signal.SIGKILL)

        def replaced():
            current = pids(ready() or {'processes': []})
            return current.get('web') == before['web'] and all(
                name in current and current[name] != before[name] for name in publishers)

        wait_for(replaced, [live.proxy])
        wait_for(lambda: mappings() == expected and resolve('shop.local'), [live.proxy])
        print('PASS adopted publishers restarted after SIGKILL, app PID unchanged')
        daemon.node = 'new-owner'
        pid = pids(ready())['parcela-tailscale-web']
        assert pid > 1 and os.getpgid(pid) == pid
        os.killpg(pid, signal.SIGKILL)

        def denied_retry():
            current = ready()
            if current and any(p['name'] == 'parcela-tailscale-web' and p['state'] == 'exited'
                               for p in current['processes']):
                return current

        current = wait_for(denied_retry, [live.proxy])
        assert not current['live']['tailscale_published']
        assert not any(TAIL in url for url in current['live']['endpoints']['web']['shared'])
        assert not mappings() and pids(current)['web'] == before['web']
        daemon.node = 'node-fixture'
        print('PASS changed node prevents retry and withdraws the URL without stopping the app')
    live.cli(source, 'devices', 'revoke', device['id'])
    assert visit(paired)[0] == 403
    if mode == 'interrupted':
        crash_owner()
    live.cli(source, 'down')
    assert live.json(source, 'status', '--current')['state'] == 'stopped'
    wait_for(lambda: not mappings(), [live.proxy])
    wait_for(lambda: withdrawn(path), [live.proxy])
    wait_for(lambda: not path.exists(), [live.proxy])
    wait_for(lambda: not resolve('shop.local'), [live.proxy])
    assert resolve('other.local')
    print('PASS', mode, 'revocation, mDNS and Serve cleanup, unrelated entries intact')
    return paired


def check_expiry(live):
    # Start a real backend early and hold back its readiness until the
    # foreground publisher exists. The target must not reach the app yet.
    source = live.checkout('timed', MANIFEST.replace('command: python3',
        'command: touch "$PARCELA_RUNTIME_DIR/unhealthy" && exec python3'))
    owner = live.spawn(source, 'up', '--name', 'timed', '--tailscale', '--ttl', '10s')
    path = wait_for(target, [live.proxy, owner])
    status = wait_for(lambda: (row := live.json(source, 'status', '--current'))
                      and row.get('live') and row, [live.proxy, owner])
    endpoint = status['recorded_session']['endpoints'][0]
    port = endpoint['backend_port']
    live.ports.append(port)
    wait_for(lambda: listening(port), [live.proxy, owner])
    assert not status['live']['tailscale_published'] and withdrawn(path)
    assert not status['live']['endpoints']['web'].get('shared')
    runtime = live.state / 'environments' / status['workspace']['id']
    (runtime / 'unhealthy').unlink()
    wait_for(lambda: serve(path)[0] == 200, [live.proxy, owner])
    owner.send_signal(signal.SIGSTOP)
    try:
        wait_for(lambda: withdrawn(path), [live.proxy, owner])
        assert listening(port) and target() == path
    finally:
        owner.send_signal(signal.SIGCONT)
    assert owner.wait(timeout=12) == 0
    wait_for(lambda: not mappings() and not path.exists(), [live.proxy])
    print('PASS Serve waits for readiness and expires independently of a frozen owner')


def check_caddy_recovery(live):
    source = live.checkout('restart', MANIFEST)
    owner = live.spawn(source, 'up', '--name', 'restart', '--tailscale')
    path = wait_for(target, [live.proxy, owner])
    wait_for(lambda: serve(path)[0] == 200, [live.proxy, owner])
    app = json.loads(serve(path)[1])['pid']
    live.ports.append(live.json(source, 'status', '--current')['recorded_session']['endpoints'][0]['backend_port'])
    evidence = live.state / 'proxy/owner.json'
    caddy = json.loads(evidence.read_text())['child']['pid']
    os.kill(caddy, signal.SIGKILL)
    wait_for(lambda: withdrawn(path), [owner])
    wait_for(lambda: json.loads(evidence.read_text())['child']['pid'] != caddy, [owner], timeout=30)
    wait_for(lambda: serve(path)[0] == 200, [owner])
    assert target() == path and json.loads(serve(path)[1])['pid'] == app
    live.cli(source, 'down')
    wait_for(lambda: not mappings() and not path.exists())
    print('PASS Serve reclaims its private socket after Caddy SIGKILL, app PID unchanged')


def check_interfaces():
    second = '192.168.6.10'
    with Live('lan-interfaces', 'caddy') as live:
        live.cli(live.root, 'config', 'set', 'sharing.lan_alias', 'alice')
        live.start_proxy()
        shop = live.checkout('shop', MANIFEST)
        photo = live.checkout('photo', MANIFEST.replace('project: shop', 'project: photo'))

        def active(source):
            return live.json(source, 'status', '--current')['live']['lan_published']

        for source, ip, name in ((shop, IP, 'shop-alice.local'), (photo, second, 'photo-alice.local')):
            data = live.json(source, 'up', '--detach', '--lan-ip', ip)
            live.ports.extend(item['backend_port'] for item in data['session']['endpoints'])
            wait_for(lambda: active(source), [live.proxy])
            assert lan_fetch(live, ip, name, path='/_parcela/ca.crt')[0] == 200
            assert lan_fetch(live, ip, name, 'Sec-Fetch-Dest: image\r\n')[0] == 403

        for ip, other in ((second, 'shop-alice.local'), (IP, 'photo-alice.local')):
            for path in ('/', '/_parcela/ca.crt'):
                try:
                    assert lan_fetch(live, ip, other, path=path)[0] == 404
                except (ConnectionResetError, ssl.SSLError):
                    pass  # Caddy can reject the SNI during TLS negotiation.
        assert resolve('shop-alice.local')
        conflict = live.checkout('busy', MANIFEST.replace('project: shop', 'project: busy'))
        with subprocess.Popen(['avahi-publish', '-a', '-R', 'busy-alice.local', second]) as rival:
            try:
                wait_for(lambda: subprocess.run(['avahi-resolve', '-4', '-n', 'busy-alice.local'],
                                                capture_output=True, timeout=8).returncode == 0, [rival])
                live.cli(conflict, 'up', '--detach', '--lan-ip', IP)
                def rejected():
                    current = live.json(conflict, 'status', '--current')['live']
                    return current.get('unavailable_lan', {}).get('web') == 'mdns_conflict'
                wait_for(rejected, [live.proxy, rival])
                assert not active(conflict) and active(shop) and active(photo)
                assert lan_fetch(live, IP, 'busy-alice.local', path='/_parcela/ca.crt')[0] == 503
                live.cli(conflict, 'down')
                print('PASS mDNS conflict leaves the unrelated LAN listeners available')
            finally:
                rival.terminate()
        subprocess.run(['ip', 'link', 'set', 'fixture', 'multicast', 'off'], check=True)
        wait_for(lambda: active(shop) is False, [live.proxy])
        assert active(photo) and live.request('shop.localhost')
        subprocess.run(['ip', 'link', 'set', 'fixture', 'multicast', 'on'], check=True)
        wait_for(lambda: active(shop), [live.proxy])
        # Moving the same address to another interface must withdraw the first binding.
        subprocess.run(['ip', 'addr', 'del', IP + '/24', 'dev', 'fixture'], check=True)
        subprocess.run(['ip', 'addr', 'add', IP + '/24', 'dev', 'fixture2'], check=True)
        wait_for(lambda: active(shop) is False, [live.proxy])
        assert active(photo) and live.request('shop.localhost')
        wait_for(lambda: not resolve('shop-alice.local'), [live.proxy])
        print('PASS per-account alias, scoped app and certificate routes, interface replacement')


def main():
    if os.getpid() != 1 or os.environ.get('CARGO_TARGET_DIR') != '/tmp':
        raise SystemExit('run with scripts/check-sharing in a private namespace')
    from live import devices
    devices.check(devices.CLIENT, IP, False)
    assert not shutil.which('dns-sd'), 'this test requires the Linux Avahi publisher'
    with socketserver.ThreadingUnixStreamServer('/run/tailscale/tailscaled.sock', LocalAPI) as server:
        server.node = "node-fixture"
        server.config = OTHER
        threading.Thread(target=server.serve_forever, daemon=True).start()
        unrelated = subprocess.Popen(['avahi-publish', '-a', '-R', 'other.local', IP])
        wait_for(lambda: resolve('other.local'), [unrelated])
        with Live('sharing-recovery', 'caddy') as live:
            live.start_proxy()
            source = live.checkout('shop', MANIFEST)
            revoked = None
            for mode in ('normal', 'recovered', 'interrupted'):
                revoked = check(live, source, mode, revoked, server)
            check_expiry(live)
            check_caddy_recovery(live)
        unrelated.terminate()
        unrelated.wait(timeout=5)
        check_interfaces()


if __name__ == '__main__':
    main()
