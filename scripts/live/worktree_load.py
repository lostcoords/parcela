"""Trusted synthetic workload for scripts/check-load-vm, entirely inside the guest."""

import http.client
import os
import sqlite3
import ssl
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, HTTPServer
from math import ceil
from pathlib import Path

ROUNDS = 64
WRITES = 8


def serve():
    name = Path.cwd().name
    data = Path(os.environ["PARCELA_DATA_DIR"])
    data.mkdir(exist_ok=True, parents=True)
    db = sqlite3.connect(data / "test.sqlite")
    db.execute("CREATE TABLE events (tree TEXT, payload BLOB)")

    class Handler(BaseHTTPRequestHandler):
        def respond(self, body):
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            row = db.execute("INSERT INTO events VALUES (?, randomblob(4096))", (name,))
            db.commit()
            self.respond(f"{name}:{row.lastrowid}".encode())

        def do_GET(self):
            if self.path in ("/entry.js", "/entry.css"):
                self.respond(Path("dist", self.path[1:]).read_bytes())
            else:
                self.respond(name.encode())

    HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()


def run(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def fixture(count):
    run("jj", "git", "init", "--colocate", "source")
    source = Path("source")
    (source / "parcela.yaml").write_text("""version: 1
project: review
services:
  web:
    http: {healthcheck: /}
    command: python -I /load.py serve
""")
    for i in range(64):
        (source / f"part{i}.js").write_text(
            f"import './part{i}.css'; document.body.dataset.part{i} = '{i}';"
        )
        (source / f"part{i}.css").write_text(f".part{i} {{ margin: {i}px }}")
    run("jj", "commit", "-m", "test: build fixture", cwd=source)
    (source / ".jj").rename("metadata")
    trees = [Path(f"w{i}") for i in range(1, count + 1)]
    for tree in trees:
        run("parcela", "create", tree.name, "--directory", tree.absolute(), cwd=source)
    return trees


def benchmark(count):
    trees = fixture(count)
    run("parcela", "config", "set", "badge", "false")
    group = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split(":")[2])

    def memory():
        return int((group / "memory.current").read_text())

    def cpu():
        return int((group / "cpu.stat").read_text().splitlines()[0].split()[1])

    baseline = memory()
    for i, tree in enumerate(trees):
        run("parcela", "up", "--no-share", "--detach", "--backend-port", str(32501 + i), cwd=tree)
    ca = ssl.create_default_context(cafile=run("parcela", "trust", "--print", cwd=trees[0]))

    def fetch(tree, method, path):
        conn = http.client.HTTPSConnection(f"{tree.name}-review.localhost", 32443, context=ca, timeout=5)
        try:
            conn.request(method, path)
            response = conn.getresponse()
            assert response.status == 200
            return response.read()
        finally:
            conn.close()

    sync = threading.Barrier(2 * count, timeout=10)
    imports = "".join(f"import './part{i}.js';\n" for i in range(64))

    def build(tree):
        times = []
        for n in range(ROUNDS):
            sync.wait()
            marker = f"{tree.name}-build-{n}"
            (tree / "entry.js").write_text(imports + f"console.log('{marker}')")
            start = time.monotonic()
            run("esbuild", "entry.js", "--bundle", "--minify", "--outdir=dist", "--log-level=error", cwd=tree)
            times.append(time.monotonic() - start)
            assert marker.encode() in fetch(tree, "GET", "/entry.js")
            assert b".part63" in fetch(tree, "GET", "/entry.css")
        return times

    def write(tree):
        times = []
        for _ in range(ROUNDS):
            sync.wait()
            for _ in range(WRITES):
                start = time.monotonic()
                body = fetch(tree, "POST", "/events")
                times.append(time.monotonic() - start)
                assert body == f"{tree.name}:{len(times)}".encode()
        return times

    with ThreadPoolExecutor(max_workers=2 * count) as pool:
        start, cpu_start, peak = time.monotonic(), cpu(), memory()
        workers = [pool.submit(fn, tree) for tree in trees for fn in (build, write)]
        while not all(job.done() for job in workers):
            peak = max(peak, memory())
            time.sleep(0.01)
        elapsed = time.monotonic() - start
        cores = (cpu() - cpu_start) / (elapsed * 1e6)
        builds = sorted(t for job in workers[::2] for t in job.result())
        writes = sorted(t for job in workers[1::2] for t in job.result())

    def p95(samples):
        return samples[ceil(0.95 * len(samples)) - 1] * 1000

    for tree in trees:
        run("parcela", "down", cwd=tree)
    print(f"\nPASS loaded_trees={count} seconds={elapsed:.3f} avg_cores={cores:.2f} "
          f"peak_delta_mib={(peak - baseline) / 2**20:.1f} "
          f"writes={len(writes)} post_p95_ms={p95(writes):.1f} "
          f"builds={len(builds)} build_p95_ms={p95(builds):.1f}")


if __name__ == "__main__":
    assert os.getuid() != 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    if sys.argv[1] == "serve":
        serve()
    else:
        benchmark(int(sys.argv[1]))
