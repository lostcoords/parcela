"""Fixed guest recipe embedded in the offline review launcher."""
import mimetypes
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

if (os.getuid() != 1501 or os.getcwd() != '/app' or
        os.listdir('/sys/class/net') != ['lo'] or
        'parcela_review' not in Path('/proc/cmdline').read_text().split()):
    raise SystemExit('requires the review guest')

# The launcher accepted every path and byte before starting this fixed
# process. Requests only look up exact entries in memory.
root = Path('/app/source')
assets = {}
for asset in root.rglob('*'):
    if asset.is_file(follow_symlinks=False):
        mime = mimetypes.types_map[asset.suffix]
        if mime.startswith('text/'):
            mime += '; charset=utf-8'
        assets['/' + str(asset.relative_to(root))] = mime, asset.read_bytes()
assets['/'] = assets['/index.html']


class Site(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def do_GET(self):
        # BaseHTTPRequestHandler normalizes repeated leading slashes in self.path.
        path = self.requestline.split()[1].partition('?')[0]
        mime, body = assets.get(path, ('text/plain', b''))
        self.send_response(200 if path in assets else 404)
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        if self.command == 'GET':
            self.wfile.write(body)

    do_HEAD = do_GET


ThreadingHTTPServer(('127.0.0.1', int(os.environ['PORT'])), Site).serve_forever()
