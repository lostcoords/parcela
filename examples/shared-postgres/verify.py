"""Exercise two disposable Git worktrees on a private PostgreSQL cluster."""
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
from urllib.parse import urlparse
from uuid import UUID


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

    def run(*args, cwd=root, stdin=None):
        return subprocess.run(args, cwd=cwd, env=env, text=True, input=stdin, check=True,
                              stdout=subprocess.PIPE).stdout

    def cli(path, *args):
        return run("parcela", "--path", path, *args)

    primary.mkdir()
    for name in ["app.py", "parcela.yaml"]:
        shutil.copy(Path(__file__).with_name(name), primary)
    run("git", "init", "-q", primary)
    run("git", "add", ".", cwd=primary)
    run("git", "-c", "user.name=Example", "-c", "user.email=demo@example.invalid",
        "-c", "core.hooksPath=/dev/null", "commit", "-qm", "fixture", cwd=primary)

    # First register both checkouts, without running their code. Provision from
    # this trusted process. No administrator credential goes to Parcela.
    main = json.loads(cli(primary, "register", "--primary"))
    review = json.loads(cli(primary, "create", "review", "--directory", preview,
                            "--new-branch", "feature/review"))["workspace"]
    names = {primary: "shop_" + str(UUID(main["id"])), preview: "shop_" + str(UUID(review["id"]))}
    if names[primary] == names[preview]:
        raise RuntimeError("Expected two distinct registration IDs")

    admin = secrets.token_hex(32)

    def sql(user, password, db, query, *, denied=None):
        pg = dict(env, PGHOST=str(root), PGPORT=str(postgres), PGUSER=user, PGDATABASE=db,
                  PGPASSWORD=password, LC_ALL="C")
        result = subprocess.run(["psql", "-XwqAt", "-v", "ON_ERROR_STOP=1"], input=query,
                                capture_output=True, text=True, env=pg)
        if denied is not None:
            if result.returncode == 0 or denied not in result.stderr:
                raise RuntimeError(f"Expected {denied} for {user} on {db}")
        else:
            result.check_returncode()

    def provision(name):
        # Only canonical UUIDs and generated hex passwords enter this SQL.
        # A database starts closed. Never attach to or alter an existing one.
        password = secrets.token_hex(32)
        sql("demo", admin, "postgres", f"""
            CREATE DATABASE "{name}" ALLOW_CONNECTIONS false;
            REVOKE ALL ON DATABASE "{name}" FROM PUBLIC;
            CREATE ROLE "{name}" LOGIN PASSWORD '{password}' CONNECTION LIMIT 5;
            GRANT CONNECT ON DATABASE "{name}" TO "{name}";
            ALTER DATABASE "{name}" ALLOW_CONNECTIONS true;
        """)
        sql("demo", admin, name, f"""
            REVOKE CREATE ON SCHEMA public FROM PUBLIC;
            GRANT USAGE, CREATE ON SCHEMA public TO "{name}";
        """)
        path = root / f"{name}.pgpass"
        with open(path, "x", opener=lambda p, flags: os.open(p, flags, 0o600)) as file:
            file.write(f"{root}:{postgres}:{name}:{name}:{password}\n")
        return password

    cluster = root / "pg"
    run("initdb", "-D", cluster, "-U", "demo", "--pwfile=/dev/stdin",
        "--auth-local=scram-sha-256", "--auth-host=reject",
        "--no-locale", "--encoding=UTF8", stdin=admin + "\n")
    run("pg_ctl", "-D", cluster, "-l", root / "postgres.log", "-w", "start",
        "-o", f"-h '' -k {root} -p {postgres}")
    try:
        sql("demo", admin, "postgres", "REVOKE ALL ON DATABASE postgres, template1 FROM PUBLIC;")
        passwords = {name: provision(name) for name in names.values()}
        for name, other in [(names[primary], names[preview]), (names[preview], names[primary])]:
            # Supply the correct password even for the wrong database so this
            # exercises PostgreSQL privileges rather than a .pgpass mismatch.
            sql(name, passwords[name], other, "SELECT 1", denied="permission denied for database")
            sql(other, passwords[name], other, "SELECT 1", denied="password authentication failed")
            sql(name, passwords[name], name, "CREATE DATABASE unexpected",
                denied="permission denied to create database")
        print("PASS  separate credentials, cross-database access and database creation refused")

        def check(path, *messages):
            name = names[path]
            url = cli(path, "url").strip()
            body = run("curl", "-q", "-fsS", "--max-time", "10", "--cacert",
                       state / "proxy/data/pki/authorities/local/root.crt",
                       "--resolve", f"{urlparse(url).hostname}:{https}:127.0.0.1", url)
            if body != cli(path, "task", "show") or body.splitlines() != [f"{name}|{name}", *messages]:
                raise RuntimeError(f"Unexpected response from {url}: {body!r}")
            print(url, name, *messages, sep="  ")

        samples = [(primary, "main's order"), (preview, "review order")]
        for path, message in samples:
            cli(path, "up", "--detach", "--no-share")
            check(path)
            cli(path, "task", "seed")
            check(path, "sample order")
            cli(path, "task", "add", "--", message)
            cli(path, "task", "seed")
        cli(primary, "restart", "--detach", "--no-share")
        for path, message in samples:
            check(path, "sample order", message)
        cli(primary, "down")
        cli(preview, "task", "add", "--", "after primary stopped")
        check(preview, "sample order", samples[1][1], "after primary stopped")
    finally:
        try:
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
