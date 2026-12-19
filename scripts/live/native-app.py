"""Only staged in the isolated systemd fixture. No framework or daemon."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socketserver
import threading
import time
from urllib.parse import urlsplit


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if self.path.startswith("/readiness-denied?"):
            self.send_error(403, "PRIVATE_reason", "PRIVATE_body")
            return
        if self.path == "/upstream-failure":
            self.close_connection = True
            return
        if self.path == "/pending-headers":
            self.connection.settimeout(10)
            Path("request-pending").touch()
            if not self.rfile.read(1):
                Path("upstream-closed").touch()
            self.close_connection = True
            return
        if self.path == "/events":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for seq in range(1200):
                self.wfile.write(f"data: {seq}\n\n".encode())
                self.wfile.flush()
                time.sleep(0.1)
            return
        info = dict(uid=os.getuid(), pid=os.getpid(), host=self.headers.get("Host"),
                    cookies=self.headers.get("Cookie"), url=os.environ["PARCELA_URL"],
                    forwarded=self.headers.get("X-Forwarded-Proto"), path=self.path)
        data = json.dumps(info).encode()
        refused = self.path == "/local-only" and info["host"] != urlsplit(info["url"]).netloc
        self.send_response(403 if refused else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Set-Cookie", "__Host-parcela-session=bad; Secure; Path=/")
        self.send_header("Set-Cookie", "app=kept; Secure; HttpOnly; Path=/")
        self.end_headers()
        self.wfile.write(data)


if __name__ == "__main__":
    extra = socketserver.ThreadingTCPServer(
        ("127.0.0.1", int(os.environ["PARCELA_PORT_CACHE"])), socketserver.BaseRequestHandler
    )
    threading.Thread(target=extra.serve_forever, daemon=True).start()
    server = ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler)
    print("Ready for integration tests", flush=True)
    server.serve_forever()
