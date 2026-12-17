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
database = "shop_" + str(UUID(os.environ["PARCELA_ENVIRONMENT_ID"]))
if os.environ["PGDATABASE"] != database or os.environ["PGUSER"] != database:
    sys.exit("Unexpected database or role")
password_file = root / f"{database}.pgpass"
if not password_file.is_file():
    sys.exit("Provision this registration before starting the example")


def sql(query, **variables):
    # No ambient PostgreSQL credentials, service files or database defaults.
    env = dict(PATH=os.environ["PATH"], PGHOST=str(root), PGPORT=str(port),
               PGUSER=database, PGDATABASE=database, PGPASSFILE=str(password_file))
    args = ["psql", "-XwqAt", "-v", "ON_ERROR_STOP=1"]
    for key, value in variables.items():
        args.extend(["-v", f"{key}={value}"])
    return subprocess.run(args, env=env, check=True, text=True, input=query, stdout=subprocess.PIPE).stdout


def show():
    return sql("SELECT current_database(), current_user; SELECT body FROM messages ORDER BY id;")


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        body = show().encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.end_headers()
        self.wfile.write(body)


match sys.argv[1:]:
    case ["prepare"]:
        sql("CREATE TABLE IF NOT EXISTS messages (id serial PRIMARY KEY, body text NOT NULL);")
    case ["serve"]:
        HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Page).serve_forever()
    case ["seed"]:
        # Serialize concurrent seeders. Existing rows are always preserved.
        sql("""
          BEGIN;
          LOCK TABLE messages IN SHARE ROW EXCLUSIVE MODE;
          INSERT INTO messages(body) SELECT 'sample order'
          WHERE NOT EXISTS (SELECT 1 FROM messages);
          COMMIT;
        """)
    case ["add", message]:
        sql("INSERT INTO messages(body) VALUES (:'body');", body=message)
    case ["show"]:
        print(show(), end="")
    case _:
        sys.exit("Expected prepare, serve, seed, add MESSAGE or show")
