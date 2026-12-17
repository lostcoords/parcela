# Example app

Run the example app in two worktrees, check each HTTPS URL and SQLite database, then remove both environments.

Allow five minutes once you have [Parcela and Caddy](/docs/getting-started#install-it-by-hand), Git, Python 3 and curl on macOS or Linux. Use the same terminal throughout. The trial keeps both apps on this machine and leaves system certificate trust alone.

## Start the first environment

Clone the [sample project](https://github.com/lostcoords/parcela/tree/main/examples/docs-demo) into a temporary directory. Review the commands in `parcela.yaml` before running them.

```sh
trial=$(mktemp -d)
git clone --depth 1 https://github.com/lostcoords/parcela.git "$trial/hello"
cd "$trial/hello/examples/docs-demo"
cat parcela.yaml
parcela doctor
```

If a check fails, [fix it](/docs/troubleshooting) before continuing. The app starts a page, an API and a worker. Setup writes a greeting to SQLite.

```sh
PARCELA_NO_TRUST=1 parcela up --detach --no-share
parcela url
curl -fsS --cacert "$(parcela trust --print)" "$(parcela url)"
```

Expect `https://hello.localhost:1443` with the default proxy port and a page that says **Hello from Parcela**. The curl command trusts the local certificate only for this request. Use the printed URL in a browser if you already [trust the local CA](/docs/cli#trust).

Check the API, the database and the worker.

```sh
curl -fsS --cacert "$(parcela trust --print)" "$(parcela url api)"
parcela task messages
parcela logs ticker --tail 2
```

Both the API and the task report `hello from primary`. The worker logs a tick every five seconds.

## Start a second checkout

Create the Git branch `feature/signup` in a new worktree and start the `signup` environment. The `-C` option runs a command in that checkout while your shell stays in the first one.

```sh
parcela create signup --new-branch feature/signup --directory "$trial/signup" --up --no-share
second="$trial/signup/examples/docs-demo"
parcela status
```

Look for two ready environments. Read from both while they run.

```sh
parcela task messages
parcela -C "$second" task messages
```

| Checkout | Web URL with the default port | Expected row |
| --- | --- | --- |
| Primary | `https://hello.localhost:1443` | `hello from primary` |
| Signup | `https://signup-hello.localhost:1443` | `hello from signup` |

Each checkout gets its own SQLite file because the sample sets `DATABASE_PATH` under `PARCELA_DATA_DIR`. If both used a fixed database path, both would read the same greeting.

## Stop and clean up

Stop the first environment and verify that the second still serves its page.

```sh
parcela down
parcela status
curl -fsS --cacert "$(parcela trust --print)" "$(parcela -C "$second" url)"
parcela -C "$second" down
```

Stop here to keep the data. To **delete the sample databases, logs and caches**, check that the paths below point to the two trial directories. Then remove each registration and its runtime data.

```sh
parcela -C "${second:?}" rm --data
parcela -C "${trial:?}/hello/examples/docs-demo" rm --data
```

Both source directories remain. If you have no edits to keep, remove the worktree and print the trial directory.

```sh
git worktree remove "$trial/signup"
cd "$trial"
pwd
```

Move the printed directory to the trash to remove the temporary clone. The proxy stays available for other apps.

## How the app works

Use [Configure your app](/docs/frameworks#services-and-setup) to adapt the sample to your project. The files below are the ones you just ran.

### parcela.yaml

The web and API services each get a port and a health check. The worker runs without a URL.

```yaml
# yaml-language-server: $schema=https://parcela.run/schema/v1.json
version: 1
project: hello

env:
  DATABASE_PATH: ${PARCELA_DATA_DIR}/hello.sqlite3

services:
  web:
    command: python3 server.py web
    http:
      healthcheck: /
  api:
    command: python3 server.py api
    http:
      subdomain: api
      healthcheck: /
  ticker:
    command: python3 worker.py

hooks:
  setup:
    command: python3 db.py setup

tasks:
  messages:
    command: python3 db.py list
```

### db.py

Setup writes the first row only if the table is empty. A normal restart skips completed setup. If setup runs again after an interruption, the seed is safe to repeat.

```python
import os
import sqlite3
import sys

database = sqlite3.connect(os.environ["DATABASE_PATH"])

if sys.argv[1] == "setup":
    database.execute("CREATE TABLE IF NOT EXISTS messages (text TEXT)")
    database.execute(
        "INSERT INTO messages SELECT ? WHERE NOT EXISTS (SELECT 1 FROM messages)",
        (f"hello from {os.environ['PARCELA_ENVIRONMENT_NAME']}",),
    )
    database.commit()
    print("database ready")
else:
    for (text,) in database.execute("SELECT text FROM messages"):
        print(text)
```

### index.html

The web service returns this page.

```html
<h1>Hello from Parcela</h1>
```

### server.py

The same script runs twice. The web process serves the page and the API reads the greeting and returns its public URL.

```python
import json
import os
import sqlite3
import sys
from contextlib import closing
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import TCPServer


class Hello(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/":
            self.send_error(404)
            return
        if sys.argv[1] == "web":
            content_type = "text/html"
            body = Path("index.html").read_bytes()
        else:
            with closing(sqlite3.connect(os.environ["DATABASE_PATH"])) as db:
                (message,) = db.execute("SELECT text FROM messages LIMIT 1").fetchone()
            data = {"message": message, "url": os.environ["PARCELA_SERVICE_API_URL"]}
            content_type = "application/json"
            body = json.dumps(data).encode() + b"\n"
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.end_headers()
        self.wfile.write(body)


class LocalServer(TCPServer):
    allow_reuse_address = True


LocalServer(("127.0.0.1", int(os.environ["PORT"])), Hello).serve_forever()
```

### worker.py

The worker writes to its process log.

```python
import time

tick = 0
while True:
    tick += 1
    print(f"tick {tick}", flush=True)
    time.sleep(5)
```
