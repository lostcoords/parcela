# Configure your app

Start with the command you already use in development. Parcela runs it, gives it a port and waits until it answers.

## Start with one server

For a single service, let Parcela propose the `parcela.yaml`. Replace `bin/web` with your own command.

```sh
parcela init --command 'bin/web --host 127.0.0.1 --port "$PORT"'
```

Check the proposed health path, then repeat with `--write` to create the file. To review an existing file, run `parcela init` on its own.

## Services and setup

If your command starts several programs, give each one its own [service](/docs/configuration#services). Parcela can then show which one failed and keep the others running where possible.

Suppose `bin/dev` starts a Rails server and a CSS watcher. Declare them separately in `parcela.yaml`. The example uses the app's existing `/up` check.

```yaml
version: 1
project: shop
services:
  web:
    command: bin/rails server -b 127.0.0.1 -p "$PORT"
    http:
      healthcheck: /up
  css:
    command: bin/rails tailwindcss:watch[always]
hooks:
  prestart:
    command: bin/rails db:prepare
```

Check which database `db:prepare` targets before launching. If the app has a first-run script, put it under `hooks.setup`. Make sure it exits after preparing data. A script that starts its own server can keep the hook from finishing.

## Bind the assigned port

| Server | Example foreground command |
| --- | --- |
| Rails | `bin/rails server -b 127.0.0.1 -p "$PORT"` |
| Django | `python manage.py runserver "127.0.0.1:$PORT"` |
| Vite | `node_modules/.bin/vite --host 127.0.0.1 --port "$PORT" --strictPort` |
| Next.js | `node_modules/.bin/next dev --hostname 127.0.0.1 --port "$PORT"` |
| Python static site | `python3 -m http.server "$PORT" --bind 127.0.0.1 --directory public` |

Adapt the flags to your installed version. Disable any option that picks a different port on conflict. Keep private files out of a static site's public directory.

Choose your runtime before the first `parcela up` in this checkout. If a version manager needs settings from your login's home, [check the executable it selects](/docs/troubleshooting#my-terminal-finds-a-different-tool).

## Accept the right origin

The browser opens `https://…localhost:1443`. Your server listens for plain HTTP on loopback. Rails and Vite accept the assigned hostnames [by themselves](/docs/configuration#allowed-hosts). Elsewhere, accept the ones in `PARCELA_HOSTS` and use `PARCELA_URL` for generated links. Trust forwarded headers only from the proxy path you control.

Choose a readiness path that returns a 2xx status before sign-in. A redirect to a login form won't pass the check.

If hot reload connects to the wrong port, inspect the WebSocket URL in the browser. The client needs the browser's secure origin. A backend port in the JavaScript bundle can work on the host and fail on a phone.

## Separate data

Two working URLs can still point at the same records. Check where a new signup goes before you start a second worker.

- For SQLite, configure the app to open a file beneath `PARCELA_DATA_DIR`. Store uploads there too.
- For PostgreSQL, give each workspace a database or schema. Derive its name from `PARCELA_ENVIRONMENT_ID` using the database's naming rules.
- Give Redis queues and cache keys a workspace prefix. Make sure the worker and web server use the same prefix.
- Use test credentials for email and payment providers. A second checkout can send a second real email.

A directory relative to the checkout also stays separate if each worktree has its own copy. Parcela's [snapshot policy](/docs/configuration#data) only covers declared paths under the assigned data directory.

## Review the first launch

Run `parcela init` and read each command. Check the private variable names, then run `parcela up` and `parcela status --wait`. Open the printed URL. If a worker didn't start, check `parcela logs` before changing the readiness timeout.

To let another browser in, review [private sharing](/docs/sharing) and the exact candidate origins first.
