"""Tiny PostgreSQL demo. Only connect to the private socket created by verify.py."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
from pathlib import Path
import subprocess
import sys
from uuid import UUID

root = Path(os.environ.get("SHOP_DEMO_SOCKET", ""))
if not root.is_absolute() or "," in str(root) or not (root / "demo.port").is_file():
    sys.exit("No demo cluster. Run python3 verify.py.")
port = int((root / "demo.port").read_text())
if not (root / f".s.PGSQL.{port}").is_socket():
    sys.exit("Demo socket is missing")
database = os.environ["PGDATABASE"]
if database != "shop_" + str(UUID(os.environ["PARCELA_ENVIRONMENT_ID"])):
    sys.exit("Unexpected database name")


def sql(query, *, provision=False, **variables):
    # No ambient PostgreSQL credentials, service files or database defaults.
    env = dict(PATH=os.environ["PATH"], PGHOST=str(root), PGPORT=str(port),
               PGUSER="provision" if provision else "shop", PGDATABASE="postgres" if provision else database)
    args = ["psql", "-XwqAt", "-v", "ON_ERROR_STOP=1"]
    for key, value in variables.items():
        args.extend(["-v", f"{key}={value}"])
    return subprocess.run(args, env=env, check=True, text=True, input=query, stdout=subprocess.PIPE).stdout


def show():
    return sql("SELECT current_database(); SELECT body FROM messages ORDER BY id;")


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        body = show().encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.end_headers()
        self.wfile.write(body)


match sys.argv[1:]:
    case ["prepare"]:
        sql(r"""
          SELECT format('CREATE DATABASE %I OWNER shop', :'db')
          WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = :'db')
          \gexec
        """, provision=True, db=database)
        sql("CREATE TABLE IF NOT EXISTS messages (id serial PRIMARY KEY, body text NOT NULL);")
    case ["serve"]:
        HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Page).serve_forever()
    case ["add", message]:
        sql("INSERT INTO messages(body) VALUES (:'body');", body=message)
    case ["show"]:
        print(show(), end="")
    case _:
        sys.exit("Expected prepare, serve, add MESSAGE or show")
