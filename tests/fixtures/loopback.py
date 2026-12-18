"""Loopback HTTP fixture with no dependency on the runner's DNS configuration."""
import os
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from socketserver import TCPServer


class Server(ThreadingHTTPServer):
    # HTTPServer resolves its own hostname at bind time. A reverse lookup
    # can stall startup for 35 seconds on hosted macOS runners.
    server_bind = TCPServer.server_bind


if __name__ == "__main__":
    Server(("127.0.0.1", int(os.environ["PORT"])), SimpleHTTPRequestHandler).serve_forever()
