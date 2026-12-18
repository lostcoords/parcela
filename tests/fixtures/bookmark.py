"""Two account states and a loopback Caddy edge. Invoked from tests/proxy.rs."""
import http.client
import json
import os
from pathlib import Path
import pty
import re
import select
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack
from concurrent.futures import ThreadPoolExecutor

cli, snippet = sys.argv[1:]
app = """
import http.server, os
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(404 if self.path == "/404" else 502 if self.path == "/502" else 200)
        self.send_header("X-Parcela-Route", "missing")
        self.end_headers()
        self.wfile.write((os.getcwd().split("/")[-1] + self.path).encode())
http.server.HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()
"""
manifest = """version: 1
project: shop
services:
  web:
    command: exec python3 app.py
    http: {healthcheck: /}
"""


def free_ports(count):
    with ExitStack() as stack:
        sockets = [stack.enter_context(socket.socket()) for _ in range(count)]
        for s in sockets:
            s.bind(("127.0.0.1", 0))
        return [s.getsockname()[1] for s in sockets]


def request(host, path="/orders/42?private=42", method="GET"):
    connection = http.client.HTTPConnection("127.0.0.1", edge_port, timeout=4)
    try:
        connection.request(method, path, headers={"Host": host, "X-Forwarded-Host": "shop.fake.example.com"})
        reply = connection.getresponse()
        assert not reply.getheader("X-Parcela-Route")
        return reply.status, reply.read()
    finally:
        connection.close()


def terminal(account):
    master, slave = pty.openpty()
    stack.callback(os.close, master)
    child = subprocess.Popen(
        [cli, "bookmark", account.host], **account.options,
        stdin=slave, stdout=slave, stderr=slave
    )
    os.close(slave)
    stack.callback(stop, child)
    output = b""
    deadline = time.monotonic() + 6
    while b"cancel: " not in output:
        assert time.monotonic() < deadline and select.select([master], [], [], 5)[0], output
        try:
            output += os.read(master, 4096)
        except OSError as error:
            raise AssertionError(output) from error
    assert account.host.encode() in output and str(account.path.resolve()).encode() in output
    code = re.search(rb"Type ([a-f0-9]+) within", output)[1]

    def respond(success, answer=code):
        os.write(master, answer + b"\n")
        result = child.wait(timeout=20)
        if success is not None:
            assert (result == 0) == success, os.read(master, 4096)
        return result == 0
    return respond


def stop(child):
    if child.poll() is None:
        child.terminate()
        child.wait(timeout=5)


class Account:
    def __init__(self, name, port, https):
        self.zone = name + ".example.org"
        self.host = "shop." + self.zone
        self.path = root / name
        self.path.mkdir()
        self.config = root / f"{name}.yaml"
        self.settings = f"proxy: {{port: {https}}}\nsharing: {{domains: [{self.zone}], domain_port: {port}}}\n"
        self.config.write_text(self.settings)
        (self.path / "app.py").write_text(app)
        (self.path / "parcela.yaml").write_text(manifest)
        self.options = dict(cwd=self.path, env=dict(
            env, PARCELA_CONFIG=str(self.config), PARCELA_STATE_DIR=str(root / f"{name}.state")
        ))
        stack.callback(self.run, "proxy", "stop")

    def start(self):
        # Allow the CLI to report its own 20s proxy startup deadline, then
        # register cleanup only once the checkout actually exists.
        self.run("up", "-d", timeout=45)
        stack.callback(self.run, "down")

    def run(self, *args, success=True, timeout=20):
        result = subprocess.run([cli, "--json", *args], **self.options, capture_output=True, timeout=timeout)
        assert (result.returncode == 0) == success, (args, result.stderr)
        if success:
            return json.loads(result.stdout)


with ExitStack() as stack:
    root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
    env = dict(HOME=str(root), PATH=os.environ["PATH"], DO_NOT_TRACK="1", PARCELA_NO_TRUST="1", PARCELA_NO_UPDATE="1")
    edge_port, a_port, b_port, a_tls, b_tls = free_ports(5)
    config = root / "Caddyfile"
    config.write_text(f"""{{
    admin off
    persist_config off
    auto_https off
}}
import "{snippet}"
http://*.alice.example.org:{edge_port} {{
    bind 127.0.0.1
    import parcela_domain 127.0.0.1:{a_port}
}}
http://*.bob.example.org:{edge_port} {{
    bind 127.0.0.1
    import parcela_domain 127.0.0.1:{b_port}
}}
""")
    edge = subprocess.Popen(["caddy", "run", "--config", str(config)], cwd=root, env=env)
    stack.callback(stop, edge)
    alice = Account("alice", a_port, a_tls)
    bob = Account("bob", b_port, b_tls)
    alice.start()
    bob.start()
    assert request(alice.host) == (200, b"alice/orders/42?private=42")
    assert request(bob.host) == (200, b"bob/orders/42?private=42")
    for status in (404, 502):
        assert request(alice.host, "/" + str(status)) == (status, f"alice/{status}".encode())
    missing = request("other.alice.example.org")
    assert missing[0] == 503 and b"parcela bookmark" in missing[1] and b"private" not in missing[1], missing
    alice.run("down")
    assert request(alice.host) == missing
    assert request(alice.host, method="HEAD") == (503, b"")
    assert request(bob.host)[0] == 200
    assert alice.run("bookmark", alice.host)["state"] == "stopped"
    for wrong in (bob.host, alice.host + "/orders/42", "https://" + alice.host, "missing.alice.example.org"):
        alice.run("bookmark", wrong, success=False)
    terminal(alice)(False, b"")
    confirm = terminal(alice)
    alice.config.write_text(alice.settings.replace("domain_port:", "pair_domains: true, domain_port:"))
    confirm(False)
    alice.config.write_text(alice.settings)
    confirm = terminal(alice)
    (alice.path / "parcela.yaml").write_text(manifest.replace("app.py", "different.py"))
    confirm(False)
    (alice.path / "parcela.yaml").write_text(manifest)
    assert request(alice.host) == missing
    confirm = terminal(alice)
    original = alice.path.with_name("old")
    alice.path.rename(original)
    try:
        alice.path.mkdir()
        (alice.path / "parcela.yaml").write_text(manifest)
        confirm(False)
    finally:
        alice.path.rename(alice.path.with_name("replacement"))
        original.rename(alice.path)
    older = terminal(alice)
    contenders = [terminal(alice), terminal(alice)]
    with ThreadPoolExecutor(max_workers=2) as pool:
        assert sum(pool.map(lambda send: send(None), contenders)) == 1
    assert request(alice.host) == (200, b"alice/orders/42?private=42")
    alice.run("down")
    older(False)
    assert request(alice.host) == missing
