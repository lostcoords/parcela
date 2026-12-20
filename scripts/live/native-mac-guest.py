"""Offline Linux guest. Connect a headless test browser to one fixed synthetic peer."""
import json
import os
from pathlib import Path
import queue
import re
import selectors
import shutil
import socket
import struct
import subprocess
import threading
import traceback

from accounts import cli
from device import (APPROVED, ROOT, SAVED, STAGE, ZONE, Terminal, devices, edge_file,
                    leaf, prepare, wait_ready)

HEADER = struct.Struct("!IH")


class Browser:
    """Frame zero carries only test commands. No frame selects a dial target."""

    def __init__(self):
        ports = Path("/sys/class/virtio-ports")
        entry, = [p for p in ports.glob("vport*") if (p / "name").read_text().strip() == "parcela.test-brave"]
        path = Path("/dev", entry.name)
        path.chmod(0o600)
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY)
        self.writing = threading.Lock()
        self.replies = queue.Queue(2)
        self.sockets = {}
        self.last = 0
        self.io = selectors.DefaultSelector()
        self.io.register(self.fd, selectors.EVENT_READ, 0)
        threading.Thread(target=self.forward, daemon=True).start()

    def send(self, channel, data):
        assert len(data) <= 16384
        buf = memoryview(HEADER.pack(channel, len(data)) + data)
        with self.writing:
            while buf:
                count = os.write(self.fd, buf)
                assert count > 0
                buf = buf[count:]

    def close(self, channel):
        link = self.sockets.pop(channel, None)
        if link:
            self.io.unregister(link)
            link.close()

    def consume(self, channel, data):
        if channel == 0:
            self.replies.put_nowait(json.loads(data))
        elif not data:
            self.close(channel)
        else:
            try:
                if channel not in self.sockets:
                    if channel <= self.last or len(self.sockets) >= 12:
                        return
                    self.last = channel
                    link = socket.create_connection(("127.0.0.1", 36441), 4)
                    self.io.register(link, selectors.EVENT_READ, channel)
                    self.sockets[channel] = link
                self.sockets[channel].sendall(data)
            except OSError:
                self.send(channel, b"")
                self.close(channel)

    def forward(self):
        pending = bytearray()
        try:
            while True:
                for key, _ in self.io.select():
                    channel = key.data
                    if channel:
                        if channel not in self.sockets:
                            continue
                        try:
                            data = key.fileobj.recv(16384)
                        except OSError:
                            data = b""
                        self.send(channel, data)
                        if not data:
                            self.close(channel)
                        continue
                    frame = os.read(self.fd, 32768)
                    assert frame
                    pending.extend(frame)
                    while len(pending) >= HEADER.size:
                        number, length = HEADER.unpack_from(pending)
                        assert length <= 16384
                        end = length + HEADER.size
                        if len(pending) < end:
                            break
                        self.consume(number, pending[HEADER.size:end])
                        del pending[:end]
        except Exception:
            self.replies.put(None)

    def step(self, action, **values):
        self.send(0, json.dumps(dict(action=action, **values)).encode())
        answer = self.replies.get(timeout=50)
        if action == "pair":
            assert isinstance(answer, str) and re.fullmatch(r"[a-zA-Z0-9 -]{4,32}", answer)
            return answer
        assert answer == {"offline": "ready", "end": "done"}.get(action, "ok")
        print("PASS Mac Brave", action)


def approve(browser, host, reject):
    with Terminal("alice", menu=True) as terminal:
        terminal.choose(host, "p")
        assert host in terminal.read("invitation expires")
        code = browser.step("pair")
        identity = terminal.read("Enter cancels")
        assert code in identity and "vm-peer-1 (user 201)" in identity
        os.write(terminal.fd, b"wrong\n" if reject else code.encode("ascii") + b"\n")
        assert (terminal.proc.wait(timeout=20) != 0) == reject
    assert not devices("bob")
    assert devices("alice") == ([] if reject else [{"node": "vm-peer-1", "user": 201, "active": True}])
    browser.step("reject" if reject else "approved")


def main():
    assert __debug__ and os.geteuid() == 0 and Path(__file__) == Path("/native-device.py")
    assert "parcelavm" in Path("/proc/cmdline").read_text().split() and os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    if serial == "device-install":
        host = prepare()
        ws = cli("alice", "up")
        assert ws["ready"] and not ws["shares"]
        cli("alice", "down", "--if-run", ws["run"])
        browser = Browser()
        browser.step("offline", host=host, ca=ROOT.read_text())
        print("PASS Mac local HTTPS session in the same Brave context")
        browser.step("connect", host=host)
        approve(browser, host, True)
        approve(browser, host, False)
        browser.step("logout")
        browser.step("fresh")
        browser.step("open")
        browser.step("up")
        assert cli("alice", "status", "--wait")["ready"]
        browser.step("down")
        assert not cli("alice", "status")["active"]
        browser.step("pause")
        shutil.copytree(ZONE, SAVED)
    else:
        assert serial == "device-reboot"
        shutil.copytree(SAVED, ZONE)
        for path in [ZONE, *ZONE.iterdir()]:
            edge_file(path)
        host = json.loads(APPROVED.read_text())["tailnet"]["device"]["fqdn"]
        wait_ready("alice", host)
        assert not list(Path("/run/systemd/sessions").glob("[0-9]*")) and leaf(host)
        browser = Browser()
        browser.step("resume")
        browser.step("denied")
        browser.step("bookmark")
        browser.step("park")
        assert cli("alice", "ui", "--revoke", "vm-peer-1") == {"revoked": "vm-peer-1"}
        assert not devices("alice")
        browser.step("denied")
        browser.step("reject")
        browser.step("end")
        result = subprocess.run([STAGE, "--json", "uninstall"], stdin=subprocess.DEVNULL,
                                capture_output=True, check=True, timeout=60)
        assert json.loads(result.stdout)["tailnet"]["logout"] == "logged_out"
        print("PASS no-login reboot, automatic Mac bookmark sign-in, revocation, unchanged local session and retired test device")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        frames = [(Path(f.filename).name, f.lineno) for f in traceback.extract_tb(error.__traceback__)]
        print("Mac fixture stopped", type(error).__name__, frames)
        raise SystemExit(1)
