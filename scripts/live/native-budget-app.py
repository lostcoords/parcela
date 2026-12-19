"""Bounded streaming fixture, launched by each unprivileged account's supervisor."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import time

BLOCK = 64 * 1024
TOTAL = 256 * 1024 * 1024


def block(offset):
    return offset.to_bytes(4, "big") + b"s" * (BLOCK - 4)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *args):
        pass

    def headers_for(self, size=None):
        self.send_response(200)
        if size is None:
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
        else:
            self.send_header("Content-Length", str(size))
        self.end_headers()

    def do_GET(self):
        if self.path in ("/download", "/cancel-download"):
            return self.transfer(upload=False)
        if self.path in ("/events", "/hold"):
            self.headers_for()
            try:
                for seq in range(1800):
                    self.wfile.write(f"data: {os.getuid()} {seq}\n\n".encode())
                    if self.path == "/hold":
                        self.rfile.read(1)
                        return
                    time.sleep(0.25)
            except ConnectionError:
                pass
            return
        body = str(os.getuid()).encode()
        self.headers_for(len(body))
        self.wfile.write(body)

    def do_POST(self):
        assert self.path in ("/upload", "/cancel-upload")
        assert int(self.headers["Content-Length"]) == TOTAL
        self.transfer(upload=True)

    def transfer(self, upload):
        count = 0
        if not upload:
            self.headers_for(TOTAL)
        try:
            while count < TOTAL:
                if upload:
                    received = self.rfile.read(BLOCK)
                    if len(received) < BLOCK:
                        count += len(received)
                        break
                    assert received == block(count)
                else:
                    self.wfile.write(block(count))
                count += BLOCK
        except ConnectionError:
            pass
        # Report only after write failure, request EOF or complete transfer.
        result = Path(self.path[1:])
        temp = result.with_suffix(".tmp")
        temp.write_text(json.dumps({"bytes": count, "at": time.monotonic()}))
        temp.replace(result)
        if upload and count == TOTAL:
            self.headers_for(0)


if __name__ == "__main__":
    assert os.geteuid() != 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()
