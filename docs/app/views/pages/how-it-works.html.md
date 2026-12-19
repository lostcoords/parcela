# How it works

Run `parcela up --detach` in the main checkout of a web project named `shop`. By default, its URL is `https://shop.localhost:1443`. The URL stays the same when you restart, even if the web server gets a different port. Parcela runs the processes and tells Caddy which port belongs to each name.

## Where Parcela runs

The first HTTP environment starts a background server under your OS user. `parcela ui` can start it too and gives you a private dashboard link. `parcela server` reports its status without starting it. You need no Parcela account.

A [shared machine](/docs/shared-machines) can have one CLI installation and a server per user. Each account manages its own Caddy. A separate front proxy is optional. [Compare the listeners](/docs/shared-machines#how-the-listeners-fit-together) before choosing how to share.

## The pieces

Each running environment has one supervisor, called its **owner**. It holds `owner.lock`, runs your hooks and services, and checks readiness. The account’s server supervises Caddy, renews HTTP routes and serves the dashboard. Stopping one environment leaves the others running.

![The CLI starts an owner for this checkout. The owner runs services and publishes routes to the shared Caddy process.](../diagrams/ownership.mmd)

Each HTTP service gets its own `$PORT`, normally between 20000 and 29999. A worker without HTTP needs no port. You can run a project made up entirely of workers without starting Caddy.

Use [`parcela config`](/docs/cli#config) to manage the proxy, trust, sharing defaults and the `ports.backend` range. The default settings file is `~/.config/parcela/config.yaml`. Parcela keeps its runtime state separately, by default in `~/.local/state/parcela`.

| Path under the state directory | What it holds |
| --- | --- |
| `registry.sqlite3` | Projects, environments, names, sessions and port leases |
| `environments/<id>/` | The owner record, process logs, opened URLs in `opens.json` and project data |
| `proxy/` | Caddy configuration, route leases and the local certificate authority |

## Names

Suppose `shop` has a web service and an API with `http.subdomain: api`. You create a jj workspace or Git worktree called `signup` alongside the main checkout.

| Checkout | Service | Hostname |
| --- | --- | --- |
| Main | Web | `shop.localhost` |
| Main | API | `api-shop.localhost` |
| Signup | Web | `signup-shop.localhost` |
| Signup | API | `api-signup-shop.localhost` |
| All checkouts | Dashboard | `parcela-dashboard.localhost` |

Browsers resolve `.localhost` to loopback without DNS configuration or changes to `/etc/hosts`. Parcela joins the service, environment and project names with hyphens. That keeps each app name one label deep, so one wildcard such as `*.dev.example.com` covers all four app hostnames when you share a domain.

## A request

By default Caddy accepts HTTPS at `127.0.0.1:1443`. Its local certificate authority signs the certificates. If you install the optional [relay](/docs/cli#relay), a system service managed by launchd or systemd forwards port 443 to Caddy. You can then use `https://shop.localhost` without typing the port.

![Caddy terminates HTTPS, then sends page loads through the badge injector and other app requests directly to the web server.](../diagrams/request.mmd)

Caddy uses the hostname to find the app. With the badge enabled, top-level page loads pass through the injector so it can add the debug menu. Requests for the menu under `/_parcela/` and the dashboard go to a private Unix socket. Assets, API calls and WebSockets go straight to the app.

Every second, the proxy renews a short lease for each active route. Five seconds after the last renewal, Caddy stops forwarding requests for that route. A local app URL without a working route returns HTTP 503.

All local accounts can reach the app's loopback ports. The dashboard requires a private sign-in link from `parcela ui`. Each local app needs separate approval for its project controls. See [Shared machines](/docs/shared-machines) for the two-account setup.

## Sharing

Sharing is off by default. Choose a flag for the run or set a default with `parcela config`. Use `--no-share` to disable all sharing for a new run. For an existing shared environment, use `parcela restart --detach --no-share`.

![The LAN, domain and tailnet routes reach the same app. Approval is required for LAN and optional for domain routes.](../diagrams/sharing.mmd)

- **`--lan`** advertises `shop.local` over mDNS using Bonjour or Avahi. Each browser needs approval. Use the account’s port (1443 by default), the macOS redirect or a [shared Linux LAN relay](/docs/shared-machines#share-on-the-lan) on port 443.
- **`--domain dev.example.com`** publishes `shop.dev.example.com`. A [front proxy](/docs/shared-machines#route-a-shared-domain) can forward HTTP to `127.0.0.1:1480`. With a [Tailscale Service](/docs/shared-machines#use-a-tailscale-service), encrypted traffic goes straight to your account’s Caddy. Either way, you can require [browser approval](/docs/shared-machines#choose-who-can-open-the-app).
- **`--tailscale`** runs Tailscale Serve for each HTTP service. Tailnet devices use the returned `.ts.net` URLs. Caddy checks the requested host and the current run’s lease on a private socket before forwarding traffic. Tailnet policy controls access. Parcela never uses Funnel.

## Lifecycle

1. **Register.** `parcela up` finds `parcela.yaml` and reserves names for the checkout. A ready environment is reused.
2. **Prepare.** For HTTP services, Parcela starts your account’s server if needed. The owner leases ports and starts the services required by hooks. It runs `setup` when due, then `prestart`.
3. **Serve.** The owner starts the remaining services in dependency order and waits for readiness checks. It verifies the app owns its listener before publishing routes. A detached start prints the URLs once ready.
4. **Stop.** `parcela down` withdraws routes and stops dependents first. The owner runs each configured stop command, sends SIGTERM to the process group, then sends SIGKILL after 10 seconds if needed. It marks the session stopped when shutdown succeeds. Source and runtime data stay in place.

After a reboot, the registry can still show the previous session as ready even though the owner is gone. If you enabled [autostart](/docs/cli#autostart), Parcela runs `up --detach` at login for environments left running, with their previous sharing flags. Otherwise, start them when you need them.

See [Architecture](/docs/architecture) for the locks, recovery rules, proxy updates and a map of the source code.
