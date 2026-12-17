"""Measure and verify two Git worktrees using private, disposable Redis sockets."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time


def verify(root):
    main, review = root / "main", root / "review"
    state, cache = root / "state", root / "assets"
    cache.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(root), DO_NOT_TRACK="1",
               GIT_CONFIG_NOSYSTEM="1", PARCELA_NO_TRUST="1", PARCELA_CONFIG="/dev/null",
               PARCELA_STATE_DIR=str(state), PRINTSHOP_CACHE=str(cache))

    def run(*args, cwd=main):
        return subprocess.run(args, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE, text=True).stdout

    def cli(path, *args):
        return run("parcela", "--path", path, *args)

    def measure(label, path, *args):
        start = time.monotonic()
        cli(path, *args)
        print(f"{label:32} {time.monotonic() - start:.3f}s")

    def runtime(path):
        identity = json.loads(cli(path, "status", "--current"))["workspace"]["id"]
        return state / "environments" / identity

    def check(directory, expected):
        data = directory / "data"
        with sqlite3.connect((data / "jobs.sqlite3").as_uri() + "?mode=ro", uri=True) as db:
            deadline = time.monotonic() + 8
            while True:
                rows = db.execute("SELECT slot, design, hit FROM jobs ORDER BY rowid").fetchall()
                if len(rows) >= len(expected) or time.monotonic() >= deadline:
                    break
                time.sleep(0.05)
        if rows != expected:
            raise RuntimeError(f"{directory}: expected {expected}, got {rows}")
        files = {file.name: file.read_bytes() for file in (data / "uploads").iterdir()}
        if files != {slot: hashlib.shake_256(design.encode()).digest(1024 * 1024)
                     for slot, design, _ in expected}:
            raise RuntimeError(f"Wrong uploads in {directory}")

    main.mkdir()
    for name in ["jobs.py", "parcela.yaml"]:
        shutil.copy(Path(__file__).with_name(name), main)
    run("git", "init", "-q")
    run("git", "add", ".")
    run("git", "-c", "user.name=Example", "-c", "user.email=example@example.invalid",
        "-c", "core.hooksPath=/dev/null", "commit", "-qm", "fixture")

    try:
        start = ("up", "--detach", "--no-share")
        measure("First start", main, *start)
        original = runtime(main)
        baseline = [("logo", "sun", 0)]
        cli(main, "task", "enqueue", "--", "logo", "sun")
        check(original, baseline)
        cli(main, "down")
        measure("Save named fixture", main, "snapshot", "starter")
        measure("Warm start", main, *start)
        measure("New worktree, restore and start", main, "create", "review", "--directory", review,
                "--new-branch", "feature/review", "--from", "starter", "--up", "--no-share")
        preview = runtime(review)
        if (original / "tmp/redis.sock").samefile(preview / "tmp/redis.sock"):
            raise RuntimeError("Shared queue socket")
        check(preview, baseline)
        cli(main, "task", "enqueue", "--", "banner", "moon")
        cli(review, "task", "enqueue", "--", "banner", "sun")
        primary_rows = baseline + [("banner", "moon", 0)]
        preview_rows = baseline + [("banner", "sun", 1)]
        check(original, primary_rows)
        check(preview, preview_rows)

        # Reset via a fresh registration. Keep the previous runtime intact.
        cli(review, "down")
        cli(review, "rm")
        cli(review, "register", "--name", "review")
        measure("Restore into fresh registration", review, "restore", "starter")
        measure("Start restored preview", review, *start)
        restored = runtime(review)
        check(restored, baseline)
        check(preview, preview_rows)
        check(original, primary_rows)
        cli(main, "down")
        cli(review, "task", "enqueue", "--", "poster", "moon")
        check(restored, baseline + [("poster", "moon", 1)])
        print("PASS  Separate queues, rows and uploads. Two cache hits. Original preview retained.")
    finally:
        if (state / "registry.sqlite3").exists():
            cli(main, "down", "--all")


if __name__ == "__main__":
    root = Path(tempfile.mkdtemp(prefix="q-", dir="/tmp")).resolve()
    try:
        verify(root)
    except BaseException:
        print(f"Run failed. Private demo files retained at {root}")
        raise
    shutil.rmtree(root)
