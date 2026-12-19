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
  One local HTTPS environment per Git worktree or jj workspace.
</p>

<p align="center">
  <a href="https://parcela.run/docs">Documentation</a> ·
  <a href="https://parcela.run/docs/getting-started">Getting started</a> ·
  <a href="https://parcela.run/docs/faq">FAQ</a>
</p>

Parcela starts your app, API and workers together. Keep your main checkout at `https://shop.localhost:1443` and test an agent’s branch at `https://signup-shop.localhost:1443`. Each checkout gets separate processes, ports and logs.

Parcela is experimental and supports macOS and Linux. The released CLI supervises native processes and uses [Caddy](https://caddyserver.com) for TLS and routing.

**Testing the native replacement?** Follow the [disposable guest guide](specs/native-installation.md). One administrator installs Parcela, and each enrolled user runs their own projects. The candidate serves local HTTPS directly with a Rust proxy. The optional Linux builds exercise [LAN sharing](specs/native-lan.md) and [private dashboard and app access](specs/native-private-access.md). On Linux x86-64 the [private PR inbox](specs/native-review-control.md) is read-only. Only the [isolated installation test](specs/native-review-control.md#installed-vm-check) and its supporting fixtures can launch review VMs. Read the [release checklist](specs/native-ingress.md#delivery-and-release-gates) and [test results](specs/native-ingress-evidence.md) before testing. Keep using the released instructions below on development machines.

**Upgrading from 0.13 or earlier?** [Stop running HTTP environments before installing 0.14](https://parcela.run/docs/faq#upgrade-parcela). Each account then refreshes its server and starts the checkouts it needs.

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
parcela up --detach --no-share
```

Open the URL in the output. `--no-share` keeps this run on the machine even if you saved sharing defaults. The first terminal `up` offers CA trust behind the system password prompt. Scripts and agents never change system trust.

`parcela logs` shows process output. `parcela down` stops the environment and retains source and data.

For [other installation methods](https://parcela.run/docs/getting-started#install-it-by-hand) and [upgrades](https://parcela.run/docs/faq#upgrade-parcela), see the guides.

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

## Manage and share environments

Run `parcela ui` for a private dashboard link. From there you can create worktrees, inspect routes, follow logs and restart a service. Use `parcela server` to check your account’s local server without starting it.

On a [shared machine](docs/app/views/pages/shared-machines.html.md), install the CLI once and choose a different HTTPS port per user. Each user runs a separate server on demand. Other local users can reach app and backend ports.

To let someone try an app, [share the app URL](https://parcela.run/docs/worktrees#share-with-another-device). Keep your dashboard link private. `parcela sharing` previews the next start. Saved sharing defaults apply to primary checkouts unless you include previews.

## Give an agent its own environment

From a trusted project, create and start a named checkout.

```sh
parcela create experiment --up --no-share
parcela -w experiment status
parcela -w experiment down
```

In Git, add `--new-branch feature/experiment` to work on a new branch or `--branch feature/experiment` for an existing local branch. Otherwise Parcela creates a detached Git worktree. In a jj repository, it creates a jj workspace. Omit `--up` and the sharing flags to leave it stopped. Try the [two-worktree example](https://parcela.run/docs/tutorial) to see each checkout use a different SQLite file.

With [declared data](https://parcela.run/docs/configuration#data), `snapshot` and `create --from` reproduce a stopped environment's dataset from explicitly declared files, with consistent SQLite backups. See [worktrees and agents](https://parcela.run/docs/worktrees#reproduce-a-test-dataset).

For pull requests, use the [GitHub inbox and offline VM preview](https://parcela.run/docs/worktrees#reviewing-an-agents-pull-request). A worktree runs code as your OS user. Only start one from a revision you trust.

Parcela sends anonymous command telemetry unless disabled. Run `parcela telemetry disable` to turn it off. [Telemetry](https://parcela.run/docs/telemetry) lists the fields and controls.

## Documentation

- [Get started](https://parcela.run/docs/getting-started) with your app, or [build the tutorial app](https://parcela.run/docs/tutorial).
- [Configure a project](https://parcela.run/docs/frameworks#services-and-setup) and [run parallel worktrees](https://parcela.run/docs/worktrees).
- Look up [CLI commands](https://parcela.run/docs/cli) and [configuration fields](https://parcela.run/docs/configuration).
- Read [environment boundaries](https://parcela.run/docs/worktrees#names-and-isolation) and the [FAQ](https://parcela.run/docs/faq).
- [Contribute](CONTRIBUTING.md), inspect the [architecture](https://parcela.run/docs/architecture), or read the [changelog](CHANGELOG.md).

## License

Copyright © 2026 LOST COORDS. Parcela is licensed under the [GNU Affero General Public License, version 3 only](LICENSE). See [COPYRIGHT](COPYRIGHT) for the project notice and third-party terms.
