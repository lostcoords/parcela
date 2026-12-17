"""Isolated Caddy, Avahi and tailscale CLI integration. Run with scripts/check-sharing."""
from http.server import BaseHTTPRequestHandler
import json
import os
import shutil
import signal
import socketserver
import subprocess
import threading
import uuid

from live.common import Live, SERVICE, wait_for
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
                        'Self': {'DNSName': TAIL + '.', 'Capabilities': ['https://tailscale.com/cap/https']}})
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


def resolve(name):
    result = subprocess.run(['avahi-resolve', '-4', '-n', name], capture_output=True, text=True, timeout=8)
    if not result.stdout:
        assert 'Timeout' in result.stderr, result.stderr
        return False
    assert result.returncode == 0 and result.stdout.split() == [name, IP], result
    return True


def check(live, source, mode, revoked):
    owner = live.spawn(source, 'up', '--primary', '--lan-ip', IP, '--tailscale')

    def ready():
        status = live.json(source, 'status', '--current')
        return status.get('state') == 'ready' and status

    status = wait_for(ready, [live.proxy, owner])
    endpoint = status['recorded_session']['endpoints'][0]
    port = endpoint['backend_port']
    live.ports.append(port)
    expected = [{'TCP': {'8443': {'HTTPS': True}}, 'Web': {
        f'{TAIL}:8443': {'Handlers': {'/': {'Proxy': f'http://127.0.0.1:{port}'}}}}}]
    wait_for(lambda: mappings() == expected, [live.proxy, owner])
    wait_for(lambda: resolve('shop.local'), [live.proxy, owner])

    def visit(cookie=''):
        return lan_fetch(live, IP, 'shop.local', cookie)

    def crash_owner():
        owner.kill()
        owner.wait(timeout=5)
        assert live.json(source, 'status', '--current')['state'] == 'interrupted'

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
        recovered = live.json(source, 'up', '--detach')
        assert recovered['recovered'] and recovered['live']['state'] == 'ready', recovered
        wait_for(lambda: visit(paired)[0] == 200, [live.proxy])
        assert mappings() == expected and resolve('shop.local')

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
    live.cli(source, 'devices', 'revoke', device['id'])
    assert visit(paired)[0] == 403
    if mode == 'interrupted':
        crash_owner()
    live.cli(source, 'down')
    assert live.json(source, 'status', '--current')['state'] == 'stopped'
    wait_for(lambda: not mappings(), [live.proxy])
    wait_for(lambda: not resolve('shop.local'), [live.proxy])
    assert resolve('other.local')
    print('PASS', mode, 'revocation, mDNS and Serve cleanup, unrelated entries intact')
    return paired


def main():
    if os.getpid() != 1 or os.environ.get('CARGO_TARGET_DIR') != '/tmp':
        raise SystemExit('run with scripts/check-sharing in a private namespace')
    assert not shutil.which('dns-sd'), 'this test requires the Linux Avahi publisher'
    with socketserver.ThreadingUnixStreamServer('/run/tailscale/tailscaled.sock', LocalAPI) as server:
        server.config = OTHER
        threading.Thread(target=server.serve_forever, daemon=True).start()
        unrelated = subprocess.Popen(['avahi-publish', '-a', '-R', 'other.local', IP])
        wait_for(lambda: resolve('other.local'), [unrelated])
        with Live('sharing-recovery', 'caddy') as live:
            live.start_proxy()
            source = live.checkout('shop', MANIFEST)
            revoked = None
            for mode in ('normal', 'recovered', 'interrupted'):
                revoked = check(live, source, mode, revoked)
        unrelated.terminate()
        unrelated.wait(timeout=5)


if __name__ == '__main__':
    main()
