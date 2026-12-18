<p align="center">
  <img src="assets/brand/logo.png" alt="Parcela Fence Buddy mascot" width="150">
</p>

<h1 align="center">Parcela</h1>

<p align="center">
  <img src="https://img.shields.io/badge/status-experimental-e8b44f" alt="Status: experimental">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built_with-Rust-b45d3c?logo=rust&amp;logoColor=white" alt="Built with Rust"></a>
  <img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux-57966f" alt="Platforms: macOS and Linux">
  <a href="https://github.com/lostcoords/parcela/actions/workflows/check.yml"><img src="https://github.com/lostcoords/parcela/actions/workflows/check.yml/badge.svg" alt="Rust checks"></a>
</p>

<p align="center">
  Deployable dev environments for your AI agents.
</p>

<p align="center">
  <a href="https://parcela.run/docs">Documentation</a> ·
  <a href="https://parcela.run/docs/getting-started">Getting started</a> ·
  <a href="https://parcela.run/docs/faq">FAQ</a>
</p>

Parcela runs a checkout's web servers, workers, and other services at named HTTPS URLs. Each jj workspace or Git worktree gets its own processes and ports, so several agents can test the app in parallel.

Parcela is experimental and supports macOS and Linux. It supervises native processes and uses [Caddy](https://caddyserver.com) for TLS and routing.

## Start an existing app

**Using a coding agent?** [Copy the setup prompt](https://parcela.run/docs/getting-started#install-it-with-your-agent) and paste it into your agent in the project root. If Parcela is already installed, run `parcela init --prompt`. The agent inspects the app and proposes how to separate your databases, jobs and uploads. For PostgreSQL, try [one development server with a database per worktree](examples/shared-postgres).

To configure the app by hand, run the following commands.

```sh
curl -fsSL https://parcela.run/install.sh | sh
cd /path/to/your/project
parcela init
```

If Parcela cannot detect a dev server, adapt `parcela init --command 'bin/web --host 127.0.0.1 --port $PORT'` to your app.

Review the generated `parcela.yaml` and [configure separate data](https://parcela.run/docs/frameworks#separate-data) before starting your app.

```sh
parcela doctor
parcela up --detach
```

Open the URL in the output, such as `https://shop.localhost:1443`. The first terminal `up` offers CA trust behind the system password prompt. Scripts and agents never change system trust.

`parcela logs` shows process output. `parcela down` stops the environment and retains source and data.

For Homebrew and source builds, see [Get started](https://parcela.run/docs/getting-started#install-it-by-hand). Upgrades are in the [FAQ](https://parcela.run/docs/faq#upgrade-parcela). The [getting started guide](https://parcela.run/docs/getting-started) also has a setup prompt for coding agents.

## Describe the whole stack

```yaml
version: 1
project: shop

services:
  web:
    command: bin/rails server -p $PORT -b 127.0.0.1
    http:
      healthcheck: /up
  jobs:
    command: bin/jobs

hooks:
  setup:
    command: bin/setup
```

Each HTTP service receives a leased port through `PORT`. Routes open after readiness checks pass. Setup runs until it succeeds once in each environment. Your configuration decides how to install dependencies and separate databases, queues, and uploads.

The primary checkout uses `https://shop.localhost:1443`. A `signup` checkout uses `https://signup-shop.localhost:1443`. Additional HTTP services add their configured prefix. Sharing with another device requires `--lan`, `--tailscale` or `--domain` for that run, or a sharing default set with `parcela config`. Saved defaults apply to primary checkouts. Previews stay local unless you explicitly request sharing or enable `sharing.previews`. Check `parcela sharing --name signup` before starting.

## Give an agent its own environment

From the configured project, create and start a named checkout:

```sh
parcela create experiment --up --no-share
parcela -w experiment status
parcela -w experiment down
```

In Git, add `--new-branch feature/experiment` to work on a new branch or `--branch feature/experiment` for an existing local branch. Otherwise Parcela creates a detached Git worktree. In a jj repository, it creates a jj workspace. Omit `--up` and the sharing flags to leave it stopped. Try the [two-worktree example](https://parcela.run/docs/tutorial) to see each checkout use a different SQLite file.

With [declared data](https://parcela.run/docs/configuration#data), `snapshot` and `create --from` reproduce a stopped environment's dataset from explicitly declared files, with consistent SQLite backups. See [worktrees and agents](https://parcela.run/docs/worktrees#reproduce-a-test-dataset).

Parcela sends anonymous command telemetry unless disabled. Run `parcela telemetry disable` to turn it off. [Telemetry](https://parcela.run/docs/telemetry) lists the fields and controls.

## Documentation

Start with the [documentation index](https://parcela.run/docs).

- [Get started](https://parcela.run/docs/getting-started) with your app, or [build the tutorial app](https://parcela.run/docs/tutorial).
- [Configure a project](https://parcela.run/docs/frameworks#services-and-setup) and [run parallel worktrees](https://parcela.run/docs/worktrees).
- Look up [CLI commands](https://parcela.run/docs/cli) and [configuration fields](https://parcela.run/docs/configuration).
- On a [shared computer](docs/app/views/pages/shared-machines.html.md), keep one server per account. Check it with `parcela server` or open a sign-in link from `parcela ui`. Local apps and backend ports are still reachable by other users.
- Read [environment boundaries](https://parcela.run/docs/worktrees#names-and-isolation) and the [FAQ](https://parcela.run/docs/faq).
- [Contribute](CONTRIBUTING.md), inspect the [architecture](https://parcela.run/docs/architecture), or read the [changelog](CHANGELOG.md).

## License

Copyright © 2026 LOST COORDS. Parcela is licensed under the [GNU Affero General Public License, version 3 only](LICENSE). See [COPYRIGHT](COPYRIGHT) for the project notice and third-party terms.
