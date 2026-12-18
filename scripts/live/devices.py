"""Use a second device as the HTTPS client. Keep its session off disk."""
import json
import re
import secrets
import shutil
import subprocess
from urllib.parse import urlsplit

from live.common import Live, wait_for

# Use the peer's own resolver and trust store, or the fixture CA passed over
# SSH for the LAN request. No edits to hosts, DNS settings or trusted roots.
CLIENT = ['python3', '-I', '-c', r"""
import http.client, json, re, ssl, sys
from urllib.parse import urlsplit

q = json.load(sys.stdin)
url = urlsplit(q['url'])
ctx = ssl.create_default_context(cadata=q.get('ca'))
conn = http.client.HTTPSConnection(url.hostname, url.port or 443, timeout=6, context=ctx)
headers = {'User-Agent': q['agent']}
if q.get('cookie'):
    headers['Cookie'] = q['cookie']
if q.get('pair'):
    headers['Sec-Fetch-Dest'] = 'document'
conn.request('GET', '/marker.txt', headers=headers)
r = conn.getresponse()
body = r.read(65536)
result = {'status': r.status, 'match': body == q['marker'].encode()}
if q.get('pair') and r.status == 403:
    match = re.search(rb'<strong>([0-9a-f]{8})</strong>', body)
    if match:
        result.update(id=match[1].decode(), cookie=r.getheader('Set-Cookie', '').split(';')[0])
print(json.dumps(result))
"""]


def serve_config():
    return json.loads(subprocess.check_output(['tailscale', 'serve', 'status', '--json'], timeout=8))


def withdrawn(host):
    lookup = subprocess.run(['avahi-resolve', '-4', '-n', host], text=True,
                            capture_output=True, timeout=9, env={'PATH': '/usr/bin:/bin', 'LC_ALL': 'C'})
    return not lookup.stdout and 'Timeout' in lookup.stderr


def check(client, ip, tailscale):
    if not (ip or tailscale):
        raise ValueError('select at least one transport')
    marker = secrets.token_hex(16)
    name = 'probe-' + secrets.token_hex(5)
    agent = 'ParcelaProbe/' + secrets.token_hex(16)
    flags = (['--lan-ip', ip] if ip else []) + (['--tailscale'] if tailscale else [])
    expected = ({'lan'} if ip else set()) | ({'tailscale'} if tailscale else set())
    before = serve_config() if tailscale else None
    with Live('peer', shutil.which('caddy')) as live:
        source = live.checkout(name, f'''version: 1
project: {name}
services:
  web:
    command: python3 -m http.server $PORT --bind 127.0.0.1 --directory public
    http: {{healthcheck: /marker.txt}}
''')
        (source / 'public').mkdir()
        (source / 'public/marker.txt').write_text(marker)
        live.start_proxy()

        def published():
            status = live.json(source, 'status', '--current')
            routes = status['live']['endpoints']['web'].get('shared_kinds', {})
            if set(routes.values()) == expected and len(routes) == len(expected):
                return {kind: url for url, kind in routes.items()}

        def request(url, **options):
            if urlsplit(url).scheme != 'https':
                raise ValueError('expected HTTPS')
            data = json.dumps(dict(url=url, marker=marker, agent=agent, **options))
            process = subprocess.run(client, input=data, capture_output=True, text=True, timeout=15)
            if process.returncode:
                raise ConnectionError('client failed DNS, TLS or connection checks for ' + urlsplit(url).netloc)
            return json.loads(process.stdout)

        try:
            live.cli(source, 'up', '--detach', '--name', 'qa', '--ttl', '3m', *flags, timeout=60)
            urls = wait_for(published, [live.proxy], timeout=30)
            if ip:
                url = urls['lan']
                host = urlsplit(url).hostname
                ca = (live.state / 'proxy/data/pki/authorities/local/root.crt').read_text()
                proof = wait_for(lambda: request(url, ca=ca, pair=True))
                cookie = proof.get('cookie', '')
                if proof['status'] != 403 or not re.fullmatch('parcela_device=[a-f0-9]{64}', cookie):
                    raise RuntimeError('expected an unapproved browser challenge')
                # Never approve by position. Match the peer's page and nonce.
                devices = live.json(source, 'devices')['devices']
                if not any(d['standing'] == 'pending' and d['id'] == proof['id']
                           and d['host'] == host and d['user_agent'] == agent for d in devices):
                    raise RuntimeError('the peer did not receive this pairing challenge')
                live.cli(source, 'devices', 'approve', proof['id'])
                allowed = request(url, ca=ca, cookie=cookie)
                live.cli(source, 'devices', 'revoke', proof['id'])
                if allowed != {'status': 200, 'match': True} or request(url, ca=ca, cookie=cookie)['status'] != 403:
                    raise RuntimeError('expected access only between approval and revocation')
                print('PASS LAN discovery, HTTPS, approval and revocation')
            if tailscale:
                wait_for(lambda: request(urls['tailscale']) == {'status': 200, 'match': True}, timeout=45)
                print('PASS Serve hostname, TLS and sample content')
        finally:
            live.cli(source, 'down', timeout=60)
            if tailscale:
                wait_for(lambda: serve_config() == before)
            if ip:
                wait_for(lambda: withdrawn('qa-' + name + '.local'))
            print('PASS publication cleanup')
