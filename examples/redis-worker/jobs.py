"""A disposable worker for synthetic, reproducible 1 MiB images."""
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile

data = Path(os.environ["PARCELA_DATA_DIR"])
uploads = data / "uploads"
identity = os.environ["PARCELA_ENVIRONMENT_ID"]


def redis(*args):
    result = subprocess.run(
        ["redis-cli", "-s", os.environ["QUEUE_SOCKET"], "--json", *args],
        stdout=subprocess.PIPE, check=True,
    )
    return json.loads(result.stdout)


def render(design):
    # Cache only synthetic assets in a private directory shared by the test.
    cache = Path(os.environ["PRINTSHOP_CACHE"])
    key = hashlib.sha256(("v1:" + design).encode()).hexdigest()
    asset = cache / key
    if asset.exists():
        return asset.read_bytes(), True
    pixels = hashlib.shake_256(design.encode()).digest(1024 * 1024)
    with tempfile.NamedTemporaryFile(dir=cache, delete=False) as staged:
        staged.write(pixels)
    os.replace(staged.name, asset)
    return pixels, False


def work():
    while True:
        _, job = redis("BLPOP", "prints", "0")
        target, slot, design = json.loads(job)
        if target != identity or not re.fullmatch("[a-z]+", slot):
            raise ValueError("wrong environment or invalid output name")
        pixels, hit = render(design)
        # Each checkout gets a private copy, even on a cache hit.
        (uploads / slot).write_bytes(pixels)
        with db:
            db.execute("INSERT INTO jobs VALUES (?, ?, ?)", (slot, design, hit))


db = sqlite3.connect(data / "jobs.sqlite3")
match sys.argv[1:]:
    case ["prepare"]:
        uploads.mkdir(exist_ok=True)
        db.execute("CREATE TABLE IF NOT EXISTS jobs (slot TEXT, design TEXT, hit INTEGER)")
    case ["enqueue", slot, design] if re.fullmatch("[a-z]+", slot):
        redis("RPUSH", "prints", json.dumps([identity, slot, design]))
    case ["work"]:
        work()
    case _:
        sys.exit("Expected prepare, work or enqueue SLOT DESIGN")
