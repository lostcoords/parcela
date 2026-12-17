"""Trusted fixture in an offline guest. Bind one fixed service, bridge one host channel."""
import base64
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
import select
import socket
import sys
import threading


class Fixture(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def do_GET(self):
        upgrade = self.path == '/ws'
        allowed = {'Host', 'Connection'}
        if upgrade:
            allowed.update({'Upgrade', 'Sec-WebSocket-Key', 'Sec-WebSocket-Version'})
        assert set(self.headers) == allowed and self.headers['Host'] == '127.0.0.1:32500'
        if not upgrade:
            assert self.path == '/'
            page = f'fixture {sys.argv[1]}'.encode()
            self.send_response(200)
            self.send_header('Set-Cookie', 'unsafe=1')
            self.send_header('Content-Length', str(len(page)))
            self.end_headers()
            print('FIXTURE SERVED', sys.argv[1], flush=True)
            self.wfile.write(page)
            return

        self.close_connection = True
        key = self.headers['Sec-WebSocket-Key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
        self.send_response(101)
        self.send_header('Upgrade', 'websocket')
        self.send_header('Connection', 'Upgrade')
        self.send_header('Sec-WebSocket-Accept', base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
        self.end_headers()
        # Echo only masked, short binary frames from this fixture.
        while header := self.rfile.read(2):
            assert len(header) == 2 and header[0] == 130 and 128 < header[1] < 254
            length = header[1] - 128
            mask = self.rfile.read(4)
            data = self.rfile.read(length)
            assert len(data) == length
            self.wfile.write(bytes([130, length]) + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))


def main():
    if os.getuid() == 0 or os.getppid() != 1 or sys.argv[0] != '/fixture.py':
        raise SystemExit('Only the disposable guest can run this fixture')
    assert sys.argv[1] in ('a', 'b', 'c')
    service = HTTPServer(('127.0.0.1', 32500), Fixture)
    threading.Thread(target=service.handle_request, daemon=True).start()
    # The host opens the hypervisor socket first. Guest bytes cannot name
    # a port or ask for a host-side connection.
    with open('/dev/vport0p1', 'r+b', buffering=0) as channel, socket.socket() as backend:
        backend.connect(service.server_address)
        print('FIXTURE READY', flush=True)
        while True:
            for source in select.select([channel, backend], [], [])[0]:
                data = os.read(source.fileno(), 4096)
                if not data:
                    return
                if source is channel:
                    backend.sendall(data)
                else:
                    while data:
                        data = data[channel.write(data):]


if __name__ == '__main__':
    main()
