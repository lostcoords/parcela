import json
import os
import sqlite3
import sys
from contextlib import closing
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import TCPServer


class Hello(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/":
            self.send_error(404)
            return
        if sys.argv[1] == "web":
            content_type = "text/html"
            body = Path("index.html").read_bytes()
        else:
            with closing(sqlite3.connect(os.environ["DATABASE_PATH"])) as db:
                (message,) = db.execute("SELECT text FROM messages LIMIT 1").fetchone()
            data = {"message": message, "url": os.environ["PARCELA_SERVICE_API_URL"]}
            content_type = "application/json"
            body = json.dumps(data).encode() + b"\n"
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.end_headers()
        self.wfile.write(body)


class LocalServer(TCPServer):
    allow_reuse_address = True


LocalServer(("127.0.0.1", int(os.environ["PORT"])), Hello).serve_forever()
