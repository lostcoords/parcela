"""Run the example in two disposable Git worktrees and one private PostgreSQL cluster."""
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
from urllib.parse import urlparse


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def verify(root):
    primary, preview = root / "shop", root / "review"
    https, postgres = port(), port()
    state = root / "state"
    env = dict(PATH=os.environ["PATH"], HOME=str(root), DO_NOT_TRACK="1", PARCELA_NO_TRUST="1",
               PARCELA_STATE_DIR=str(state), PARCELA_CONFIG=str(root / "config.yaml"),
               SHOP_DEMO_SOCKET=str(root), GIT_CONFIG_NOSYSTEM="1")
    (root / "config.yaml").write_text(json.dumps({"proxy": {"port": https}}))
    (root / "demo.port").write_text(str(postgres))

    def run(*args, cwd=root):
        return subprocess.run(args, cwd=cwd, env=env, text=True, check=True, stdout=subprocess.PIPE).stdout

    def cli(path, *args):
        return run("parcela", "--path", path, *args)

    primary.mkdir()
    for name in ["app.py", "parcela.yaml"]:
        shutil.copy(Path(__file__).with_name(name), primary)
    run("git", "init", "-q", primary)
    run("git", "add", ".", cwd=primary)
    run("git", "-c", "user.name=Example", "-c", "user.email=demo@example.invalid",
        "-c", "core.hooksPath=/dev/null", "commit", "-qm", "fixture", cwd=primary)

    cluster = root / "pg"
    run("initdb", "-D", cluster, "-U", "demo", "--auth-local=trust", "--auth-host=reject",
        "--no-locale", "--encoding=UTF8")
    run("pg_ctl", "-D", cluster, "-l", root / "postgres.log", "-w", "start",
        "-o", f"-h '' -k {root} -p {postgres}")
    try:
        run("psql", "-Xw", "-h", root, "-p", str(postgres), "-U", "demo", "-d", "postgres",
            "-c", "CREATE ROLE shop LOGIN; CREATE ROLE provision LOGIN CREATEDB; GRANT shop TO provision;")
        cli(primary, "up", "--detach", "--no-share")
        cli(primary, "create", "review", "--directory", preview, "--new-branch", "feature/review", "--up", "--no-share")
        samples = [(primary, "main's order"), (preview, "review order")]
        for path, message in samples:
            cli(path, "task", "add", "--", message)
        cli(primary, "restart", "--detach", "--no-share")

        def check(path, *messages):
            env_id = json.loads(cli(path, "status", "--current"))["workspace"]["id"]
            name = "shop_" + env_id
            url = cli(path, "url").strip()
            body = run("curl", "-q", "-fsS", "--max-time", "10", "--cacert",
                       state / "proxy/data/pki/authorities/local/root.crt",
                       "--resolve", f"{urlparse(url).hostname}:{https}:127.0.0.1", url)
            if body != cli(path, "task", "show") or body.splitlines() != [name, *messages]:
                raise RuntimeError(f"Unexpected response from {url}: {body!r}")
            print(url, name, *messages, sep="  ")
            return name

        if len({check(path, message) for path, message in samples}) != 2:
            raise RuntimeError("Expected two distinct databases")
        cli(primary, "down")
        cli(preview, "task", "add", "--", "after primary stopped")
        check(preview, samples[1][1], "after primary stopped")
    finally:
        try:
            if (state / "registry.sqlite3").exists():
                cli(primary, "down", "--all")
            run("parcela", "proxy", "stop")
        finally:
            run("pg_ctl", "-D", cluster, "-w", "stop", "-m", "fast")


if __name__ == "__main__":
    root = Path(tempfile.mkdtemp(prefix="shop-", dir="/tmp")).resolve()
    try:
        verify(root)
    except BaseException:
        print(f"Run failed. Private demo files retained at {root}")
        raise
    shutil.rmtree(root)
