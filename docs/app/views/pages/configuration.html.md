# Configuration

Put the commands your team runs in `parcela.yaml`. Put values specific to your login in a private file. The administrator chooses the machine's HTTPS port and who may share an app.

Use `version: 1` for the project file.

## Project file

Run `parcela init` from the directory that contains the file or a directory below it. The search stops at a nested Git or jj checkout. With an existing file, the command shows what would run without starting anything.

```yaml
version: 1
project: shop
env:
  MEDIA_DIR: ${PARCELA_DATA_DIR}/uploads
services:
  web:
    command: bin/web --host 127.0.0.1 --port "$PORT"
    http:
      healthcheck: /up
  api:
    command: bin/api --host 127.0.0.1 --port "$PORT"
    http:
      subdomain: api
      healthcheck: /health
  jobs:
    command: bin/jobs
    depends_on: [api]
hooks:
  setup:
    command: bin/prepare
  prestart:
    command: bin/migrate
data:
  files: [uploads]
  sqlite: [shop.sqlite3]
```

Here `bin/web` and the other commands stand for your project's own programs. The example assumes the app writes uploads and its database under `PARCELA_DATA_DIR`. Declaring a path for snapshots doesn't change where your app writes.

## Services

| Field | How Parcela uses it |
| --- | --- |
| `command` | Runs a shell command from the checkout. Keep the server in the foreground. |
| `working_dir` | Changes the command's working directory to a folder inside the checkout. |
| `http.healthcheck` | Requests this path and waits for an HTTP 2xx response. Each HTTP service binds to its own `127.0.0.1:$PORT`. |
| `http.subdomain` | Distinguishes another HTTP service, such as `api`. Leave it out for the main service, which gets the checkout's main address. Each other HTTP service needs its own subdomain. Wildcard routes are unsupported. |
| `healthcheck` | Runs a shell check for a service without `http`. Exit with zero when ready. |
| `depends_on` | Waits for the named services to be ready before running this command. |
| `env` | Adds variables for this service. Top-level `env` also reaches hooks. |
| `stop` | Runs a cleanup command for effects outside the child process tree. Check what it stops before using it. |
| `compose` | Selects the [Linux Compose dependency](#compose) in place of a command. |

Set `readiness_timeout_seconds` at the top level to change the startup limit. The default is 60 seconds and the maximum is 86400. Hook execution has separate timing. Raising the limit won't fix a server that binds the wrong address.

## Hooks

Each hook takes a `command`. `setup` and `prestart` can also declare `depends_on`, so a migration can wait for a local database to become ready.

- `setup` prepares fresh workspace data. After it succeeds, a normal restart skips it.
- `prestart` runs before each new launch. Make it safe to repeat.
- `teardown` is a [final action](/docs/worktrees#retire-a-checkout) the owner approves separately in the local dashboard. Starting, stopping and retiring a checkout never trigger it automatically. It runs after every service has stopped, so it can't use `depends_on`. Projects with a [Compose dependency](#compose) can't run one.

A service's `stop` command is different. It runs during shutdown. Use it only when that service started something the run supervisor can't stop directly.

## Runtime variables

Use `$NAME` in shell commands and `${NAME}` in YAML `env` values. If a referenced input is missing, startup stops before setup.

| Variable | Value |
| --- | --- |
| `PORT` | The current HTTP service's backend port. Workers don't receive it. |
| `PARCELA_HOSTNAME` | The assigned local hostname for the HTTP service. |
| `PARCELA_URL` | The local HTTPS origin. Workers use the main HTTP service's origin when present. |
| `PARCELA_SERVICE_API_URL` | The local URL of a service named `api`. Use `_HOSTNAME` or `_PORT` for its host or backend port. |
| `HOST` | Always `127.0.0.1`. |
| `PARCELA_DATA_DIR` | The persistent directory reserved for this workspace. |
| `PARCELA_RUNTIME_DIR` | The workspace's private directory. It contains `PARCELA_DATA_DIR`. |
| `PARCELA_PRIMARY_DIR` | The repository's main checkout, or this directory if there isn't one. |
| `PARCELA_PROJECT_ID` | The project identifier. |
| `PARCELA_ENVIRONMENT_ID` | The workspace ID, stable across runs. |
| `PARCELA_ENVIRONMENT_NAME` | A readable name. It can match another checkout's name. |
| `PARCELA_ROLE` | The workspace role, such as `preview`. |
| `PARCELA_HOSTS` | Comma-separated hostnames this HTTP service can be opened at, shared ones included. |
| `PARCELA_CANDIDATE_HOSTS` | Comma-separated hostnames that a future share might use. |
| `PARCELA_CANDIDATE_ORIGINS` | The corresponding origins. A candidate doesn't mean a share is active. |

Parcela sets `HOST`, `PORT`, `COMPOSE_PROJECT_NAME` and every name that starts with `PARCELA_`. You can't define them under `env`.

### Allowed hosts

Many development servers refuse a hostname they don't know. Parcela also puts the `PARCELA_HOSTS` list in `RAILS_DEVELOPMENT_HOSTS` and `__VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS`, so Rails and Vite accept your shared addresses without a change to the project. Set either one under `env` or in the private inputs to replace the list.

For another framework, read the variable in its development settings. In Django:

```python
ALLOWED_HOSTS = os.environ.get("PARCELA_HOSTS", "").split(",")
```

For an extra listener, declare `ports: [cache]` at the top level. The command gets `PARCELA_PORT_CACHE`. Your program still has to bind the port. An extra port doesn't get an HTTPS route.

## How Parcela finds tools

With your usual Ruby or Node version active, run `parcela up` inside the checkout. Each new run from that directory records the tool directories on your terminal's `PATH`. Dashboard starts and restarts can use the same tools after you close the terminal.

Each checkout has its own list. Running `parcela -C ../shop up` from another project uses the list saved in `shop`. A checkout without a saved list starts with `/usr/local/bin:/usr/bin:/bin` when you start it from elsewhere. To change versions, stop the app, select the new version in that checkout and run `parcela up` again.

Parcela keeps the order of existing absolute directories it can verify. It resolves links, skips duplicates and excludes paths that another ordinary user could change. A project can extend that list with `PATH: '${PARCELA_PRIMARY_DIR}/bin:${PATH}'` under `env`. A private `PATH` overrides the project's choice.

Only tool directories carry over from the terminal. Apps default to `LANG=C.UTF-8` so they can read text with accents and other scripts. Set `LANG` in the project or private inputs if you need another locale.

Commands run as you with a separate `HOME` and cache for each workspace. This keeps app settings out of your login's dotfiles. A program running as you can still read files you can read. Review the project before starting it.

## Private inputs

Use private inputs for app settings that don't belong in source control. They're also useful for a tool that depends on shell aliases or reads a version file from your login's home directory. For a version manager, point `PATH` at the directory containing the installed executable.

Run `parcela init --inputs`. This registers the checkout without launching it and prints the path to `environment.json`. Create that file as the enrolled user with mode `0600`. Use a regular file and keep it out of the checkout.

```json
{
  "PATH": "/opt/dev/bin:/usr/local/bin:/usr/bin:/bin",
  "APP_MODE": "development",
  "OLD_SETTING": null
}
```

Replace `/opt/dev/bin` with the actual tools directory. A string is literal, so `$PATH` inside this file won't expand. A null value removes the variable. The file can hold up to 128 names in 32 KiB. It can't set the names Parcela reserves for `env`, or `HOME`, `TMPDIR`, `XDG_CACHE_HOME` and `PWD`.

Every command you approve can use these values. A command can also print them to a log. Review each checkout before adding credentials. Stop and start the app to pick up changes.

## Data

The optional `data` section lists paths relative to `PARCELA_DATA_DIR`. List regular files or directories under `files`. List SQLite databases separately under `sqlite`, without their `-wal`, `-shm` or `-journal` files. Paths can't overlap or point at credentials such as `.env` files and private keys. [Save and restore a snapshot](/docs/worktrees#reproduce-a-test-dataset) from the local dashboard.

External databases need their own isolation and backup policy. [Check the connection target](/docs/frameworks#separate-data) before running a second checkout.

## Compose

The Linux pilot can start a Compose dependency for a host process. Parcela requires at least one command that runs on the host. The containers use preloaded images with networking disabled.

This example assumes `compose.yaml` at the checkout root defines a service named `writer`. Your `bin/web` command runs on the host and waits for `writer` to start.

```yaml
version: 1
project: shop
services:
  fixtures:
    compose:
      file: compose.yaml
      services: [writer]
  web:
    depends_on: [fixtures]
    command: bin/web --host 127.0.0.1 --port "$PORT"
    http:
      healthcheck: /
```

Set `DOCKER_HOST` in the private inputs to the approved local Docker socket. A host command can use `PARCELA_COMPOSE_WRITER_ID` with `docker exec`. The container has no TCP port for your app to connect to. Engine access gives project commands control over that engine. See the [supported Compose file and limits](https://github.com/lostcoords/parcela/blob/main/specs/native-compose.md).

## Tasks

Run one-off tasks with the project's own tools. Commands you run in your terminal won't automatically receive a supervised service's private inputs.

## Account settings

The optional `~/.config/parcela/config.yaml` belongs to the enrolled user. Use mode `0700` on its directory and `0600` on the file.

```yaml
version: 1
max_runs: 3
data_location: home
```

A personal run limit can't exceed the administrator's limit. Starts in progress and runs still closing count toward it. The default storage location is `installation`. Choosing `home` puts new workspaces under `~/.local/share/parcela/workspaces`. Existing registrations keep their original directories.

## Schemas

Use the [project schema](/schema/native/project-v1.json) in your editor. The [account settings](/schema/native/account-v1.json), [private inputs](/schema/native/inputs-v1.json) and [installation policy](/schema/native/policy-v1.json) have separate schemas. Check private files locally. For scripts, use the [status contract](/schema/native/status-v1.json).
