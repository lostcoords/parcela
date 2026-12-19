"""Synthetic HTTP fixture. Only staged in the disposable no-NIC guest."""
import base64
import hashlib
import json
import os
import socket
import sqlite3
import threading
import time
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

if (os.getuid() != 1501 or os.getcwd() != '/app' or
        os.listdir('/sys/class/net') != ['lo'] or
        'parcela_review_fixture' not in open('/proc/cmdline').read().split()):
    raise SystemExit('requires the review guest')

source = Path(__file__)
seed = source.with_name('data') / 'seed.bin'
if (source != Path('/app/source/app.py') or Path('/app.py').exists() or
        any(path.stat().st_uid != 1501 for path in (source, seed)) or
        set(os.environ) - {'PORT', 'PATH', 'HOME', 'LC_CTYPE'}):
    raise SystemExit('requires the extracted private fixture')
payload = seed.read_bytes()
if payload[:2] != b'\x00\xff' or payload[2:] not in (b'*', b'+'):
    raise SystemExit('wrong binary source')
pull = payload[2]
source_sha256 = hashlib.sha256(source.read_bytes()).hexdigest()
launch = os.urandom(16).hex()
assets = threading.Barrier(8, timeout=4)
cancelled = threading.Event()
with sqlite3.connect('app.db') as db:
    db.execute('CREATE TABLE IF NOT EXISTS markers (id INTEGER PRIMARY KEY)')
db.close()


class App(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def send(self, data, mime='text/plain', code=200, extra=()):
        self.send_response(code)
        self.send_header('Content-Length', str(len(data)))
        self.send_header('Content-Type', mime)
        for name, value in extra:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def api(self, body=b''):
        with sqlite3.connect('app.db') as db:
            if self.command == 'POST':
                with open('marker', 'w') as marker:
                    marker.write('fixture')
                db.execute('INSERT OR IGNORE INTO markers VALUES (1)')
                os.environ['FIXTURE_STATE'] = 'fixture'
            row = db.execute('SELECT id FROM markers LIMIT 1').fetchone()
        db.close()
        state = [os.path.exists('marker'), row is not None, 'FIXTURE_STATE' in os.environ]
        self.send(json.dumps(dict(method=self.command, path=self.path,
                                  host=self.headers.get('Host'),
                                  origin=self.headers.get('Origin'),
                                  cookie=self.headers.get('Cookie'),
                                  forwarded_proto=self.headers.get('X-Forwarded-Proto'),
                                  body=body.decode(), launch=launch, state=state,
                                  source=source_sha256, pull=pull, uid=os.getuid(),
                                  cancelled=cancelled.is_set())).encode(), 'application/json')

    def do_POST(self):
        length = int(self.headers.get('Content-Length', '-1'))
        if self.path.split('?', 1)[0] == '/api' and 0 <= length <= 1048576:
            self.api(self.rfile.read(length))
        else:
            self.send_error(400)

    def do_GET(self):
        path = self.path.split('?', 1)[0]
        if path in ('/', '/deep/link'):
            self.send(b'<!doctype html><main id="app">loading</main>'
                      b'<script src="/assets/main.js"></script>', 'text/html', extra=[
                          ('Set-Cookie', 'session=fixture; Path=/; Secure; HttpOnly; SameSite=Strict'),
                          ('Alt-Svc', 'clear'),
                          ('Set-Cookie', 'wide=bad; Domain=' + self.headers['Host'].split(':')[0] + '; Path=/; Secure'),
                          ('Set-Cookie', '__Host-parcela-guest=bad; Secure; Path=/')])
        elif path == '/assets/main.js':
            self.send(b"fetch('/api').then(r=>r.json()).then(x=>{"
                      b"document.querySelector('#app').textContent='ready';"
                      b"window.fixture=x;});", 'text/javascript')
        elif path == '/redirect':
            self.send(b'', code=302, extra=[('Location', '/login')])
        elif path == '/login':
            self.send(b'login')
        elif path == '/api' or path.startswith('/echo/'):
            self.api()
        elif path == '/events':
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Connection', 'close')
            self.end_headers()
            try:
                self.wfile.write(b'data: ready\n\n')
                while True:
                    time.sleep(.05)
                    self.wfile.write(b': heartbeat\n\n')
            except OSError:
                cancelled.set()
        elif path == '/ws':
            self.websocket()
        elif path.startswith('/asset/'):
            assets.wait()
            self.send(path.encode())
        elif path == '/large':
            self.send_response(200)
            self.send_header('Content-Length', str(8 << 20))
            self.end_headers()
            for _ in range(1024):
                self.wfile.write(b'x' * 8192)
        else:
            self.send_error(404)

    def websocket(self):
        # This fixture echoes one short masked text message at a time.
        if self.headers.get('Upgrade', '').lower() != 'websocket':
            return self.send_error(400)
        key = self.headers['Sec-WebSocket-Key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
        accept = base64.b64encode(hashlib.sha1(key.encode()).digest()).decode()
        self.send_response(101)
        self.send_header('Connection', 'Upgrade')
        self.send_header('Upgrade', 'websocket')
        self.send_header('Sec-WebSocket-Accept', accept)
        self.end_headers()
        self.close_connection = True
        while True:
            header = self.rfile.read(2)
            if len(header) < 2 or header[0] not in (129, 136) or not 128 <= header[1] <= 253:
                return
            size = header[1] - 128
            mask = self.rfile.read(4)
            data = self.rfile.read(size)
            if len(mask) != 4 or len(data) != size:
                return
            plain = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            self.wfile.write(bytes([header[0], size]) + plain)
            if header[0] == 136:
                return


with ThreadingHTTPServer(('127.0.0.1', int(os.environ['PORT'])), App) as server:
    server.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    server.serve_forever()
