"""Only the S3 guest stages this variant of the installed fixture app."""
import base64
import hashlib
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import time

from native_app import Handler


class SuspendHandler(Handler):
    def do_POST(self):
        path, _, role = self.path.partition("?")
        if (role not in ("owner", "agent") or path != "/sleep-upload"
                or self.headers.get("Content-Length") != "2"):
            return self.send_error(400)
        self.close_connection = True
        self.connection.settimeout(6)
        if self.rfile.read(1) != b"a":
            return self.send_error(400)
        Path(f"{role}-upload-started").touch()
        try:
            if self.rfile.read(1):
                Path(f"{role}-expired-upload").touch()
        except ConnectionResetError:
            pass
        Path(f"{role}-upload-closed").touch()

    def do_GET(self):
        path, _, role = self.path.partition("?")
        if path.startswith("/wake/"):
            # A 503 on the wire cannot prove that the app saw no request.
            actor = path.split("/", 3)[2]
            if actor not in ("agent", "owner", "control"):
                actor = "unknown"
            with Path(f"{actor}-wake-requests").open("a") as log:
                print(self.path, file=log)
        if role not in ("owner", "agent") or path not in (
                "/sleep-events", "/sleep-h2-events", "/sleep-websocket"):
            return super().do_GET()
        websocket = path == "/sleep-websocket"
        if websocket:
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.send_response(101)
            self.send_header("Connection", "Upgrade")
            self.send_header("Upgrade", "websocket")
            self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
        else:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.close_connection = True

        def emit(message):
            if websocket:
                self.wfile.write(bytes([0x81, len(message)]) + message)
            else:
                self.wfile.write(b"data: " + message + b"\n\n")

        # No second message can be buffered before suspend. The guest
        # verifies that less than four seconds of active time elapsed.
        deadline = time.clock_gettime(time.CLOCK_BOOTTIME) + 5
        emit(b"live")
        while time.clock_gettime(time.CLOCK_BOOTTIME) < deadline:
            time.sleep(.01)
        try:
            emit(b"expired")
        except (BrokenPipeError, ConnectionResetError):
            pass
        # Hold the stream open. A client frame written after the guest
        # returns from S3 must never arrive at this backend.
        self.connection.settimeout(6)
        try:
            if self.rfile.read(1) and websocket:
                Path(f"{role}-expired-client-frame").touch()
        except ConnectionResetError:
            pass
        Path(f"{role}-{path.removeprefix('/sleep-')}-closed").touch()


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), SuspendHandler).serve_forever()
