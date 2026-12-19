"""Fixed guest recipe embedded in the offline review launcher."""
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

if (os.getuid() != 1501 or os.getcwd() != '/app' or
        os.listdir('/sys/class/net') != ['lo'] or
        'parcela_review' not in Path('/proc/cmdline').read_text().split()):
    raise SystemExit('requires the review guest')

index = Path('/app/source/index.html').read_bytes()


class Index(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def do_GET(self):
        # BaseHTTPRequestHandler normalizes repeated leading slashes in self.path.
        path = self.requestline.split()[1].partition('?')[0]
        found = path in ('/', '/index.html')
        self.send_response(200 if found else 404)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(index) if found else 0))
        self.end_headers()
        if found and self.command == 'GET':
            self.wfile.write(index)

    do_HEAD = do_GET


ThreadingHTTPServer(('127.0.0.1', int(os.environ['PORT'])), Index).serve_forever()
