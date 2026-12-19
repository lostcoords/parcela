# Contribute to Parcela

Parcela's Rust CLI supervises local development processes. The released CLI uses Caddy for HTTPS and routing. The native candidate has a dedicated Rust edge and issuer. Read [Architecture](https://parcela.run/docs/architecture) before changing lifecycle, routing, state, or process ownership.

For the contract governing LAN and Tailscale routing, see the [multi-user sharing specification](https://github.com/lostcoords/parcela/blob/main/specs/sharing.md). It covers account ownership, enrollment, migration and acceptance tests.

## Build and check code

The reference suite requires Rust, Cargo, jj, Caddy 2, curl, OpenSSL, lsof and Python 3 on `PATH`. Missing proxy tools fail the affected tests.

```sh
cargo build --locked
scripts/check
```

`scripts/check` runs formatting checks, Clippy with warnings denied, Rust tests, and Python tests. Use jj for version control in this repository and preserve unrelated working changes.

Some Rust tests are randomized: the injector, `parcela.yaml` loading and their parsers run against many generated inputs (`src/fuzz.rs`). `PARCELA_FUZZ_ROUNDS` runs more rounds, and a failure prints the `PARCELA_FUZZ_SEED` that replays it. The nightly `Stress` workflow runs every test and live suite several times on Linux and macOS, with far more rounds, to catch flaky tests and races before a push does.

`cargo llvm-cov` measures which code the tests reach. To include the live suites, export `cargo llvm-cov show-env --export-prefix`, then run `scripts/check-live` and `cargo test` before `cargo llvm-cov report`.

## Check the native HTTPS work

The [replacement design](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress.md) is in development. Its independent check needs Rust, Git, jj and Node 24 or newer. It runs without Caddy, npm packages, machine enrollment or changes to system trust.

```sh
scripts/check-native
```

The script runs Clippy and the native library tests. The forwarding fixture creates a temporary CA, two exact localhost certificates and two app fixtures. It changes the second route 100 times while checking WebSockets, HTTP/1.1, HTTP/2 and server-sent events. It must disconnect streams on the withdrawn route. This fixture models accounts with UUIDs. Run the separate [installed tests](https://github.com/lostcoords/parcela/blob/main/specs/native-installation.md) on disposable guests for real accounts and browsers. Report results against the [acceptance criteria](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-contract.md#verification-and-operating-budgets), including skipped cases and unavailable platforms.

## Verify live behavior

Use the isolated harness instead of starting this repository's environment for a test.

```sh
scripts/check-live
scripts/check-live docs-example
scripts/check-live recovery --case owner_crash
```

The `updates` suite runs an installer round-trip with local download fixtures and a real proxy. It verifies that concurrent refreshes replace one proxy, preserve app PIDs and hooks, keep the CA and front door, and leave deliberately stopped or newer proxies alone.

The `dashboard` suite checks the local UI over real Caddy. Set `PARCELA_PLAYWRIGHT_MODULE` to an installed Playwright module path to also run its Chromium interaction checks. `PARCELA_CHROMIUM_EXECUTABLE` can select an existing Chromium binary. The browser runs headless, and its HTTP requests verify Caddy with the fixture's CA without changing system trust. Set `PARCELA_DASHBOARD_ARTIFACTS` to a directory to retain desktop and mobile screenshots.

On Linux, `scripts/check-accounts` runs two disposable accounts with separate state, HTTPS ports and dashboard sessions behind one front Caddy with a disposable wildcard TLS certificate. It requires OpenSSL, unprivileged user namespaces, subordinate UID and GID ranges, `ip`, `curl`, `setpriv`, `lsof` and Caddy. It runs on a private network and uses no sudo.

Set `PARCELA_UPGRADE_BINARY` to test a local copy of an older CLI with `scripts/check-live upgrades`. By default the `upgrades` suite downloads the two latest releases older than the build (or the tags in `PARCELA_UPGRADE_FROM`), starts environments and the proxy with each, then verifies owner control and proxy replacement. Compatible upgrades preserve the app processes. Older writers require an explicit stop before refresh. The download path needs network access to GitHub.

The `sharing` suite serves a run at `<name>.<domain>` on a loopback port and checks that `down` and `--no-share` leave no listener. The ordinary live suite never selects a physical LAN address. Run `scripts/check-sharing` for the LAN checks.

On Linux, `scripts/check-sharing` tests LAN pairing, device revocation and cleanup after a normal stop, owner recovery and a stop while interrupted. It runs Avahi, D-Bus and Caddy inside private network, mount, user and PID namespaces. Set `PARCELA_UPGRADE_BINARY` to the absolute path of an older local binary to also exercise a LAN share across the upgrade. The real Tailscale CLI talks to a local test server that removes each foreground Serve mapping when its client disconnects. This checks client lifetimes and preserves unrelated mappings. Actual tailnet access and daemon cleanup still need an authorized test tailnet.

Install Caddy, `lsof`, `ip`, `dbus-daemon`, `avahi-daemon`, `avahi-publish`, `avahi-resolve` and the `tailscale` CLI. For the peer check, enable .local resolution through Avahi, such as `nss-mdns`. The script requires unprivileged user namespaces with subordinate UID and GID ranges. It needs no running host daemons or sudo.

To verify a real second device after authorization, run `scripts/check-devices CLIENT --lan-ip ADDRESS` from Linux. Use the server’s private IPv4 address and a trusted SSH host on the same LAN with Python 3 and working .local resolution. The client reads a disposable CA over SSH for this check only. Parcela verifies the browser request, approves it, checks the marker page, revokes access and verifies that the name disappears from the host’s Avahi daemon.

Use `--tailscale` instead or alongside `--lan-ip` only when authorized to publish a temporary page on the default Tailscale node. The tailnet policy controls access to this page. The check compares Serve configuration before and after the run. It does not provision a Tailscale Service. Each run uses a fresh state directory and a three-minute preview lifetime. No credentials or trust settings are installed on the client.

For relay and trust changes, `scripts/check-relay-vm` boots a networkless, diskless Arch Linux guest. See the script header for the signed inputs and tools. Append the signed Avahi and libdaemon packages to exercise the shared LAN relay with two accounts, browser approvals, crash recovery and removal. It checks password refusal, explicit CA trust and removal, systemd activation, busy ports, ownership checks and uninstall. The first terminal run disables automatic trust. It cannot prove browser trust or macOS behavior.

The `compose` suite needs Docker. It also checks that a Compose older than 2.24.4 is refused.

The `recovery` suite kills, freezes and starves Parcela's own processes: owners, the proxy and Caddy, at chosen and at random moments. `random_crashes` prints its seed; `PARCELA_CHAOS_SEED` replays one and `PARCELA_CHAOS_ROUNDS` runs more rounds.

Each fixture uses a disposable directory, isolated state, an untrusted test CA, and explicit ports from 30000 through 32767. The runner builds once and writes a JSON report per suite. `--output DIR` retains reports at a chosen path. `--caddy PATH` selects Caddy.

`--jobs N` runs suites at once, each in its own process with its own slice of those ports, and splits the `recovery` cases across the jobs, since that suite is most of the run. `scripts/check-live --jobs 8` takes about a minute on a laptop instead of about six. Each recovery case's report records its seconds. The live suites use `target/debug/parcela`, or the one under `CARGO_TARGET_DIR`, so a build into another target directory leaves a running suite alone.

Do not change system trust or take over occupied listeners. Tests with a terminal must set `PARCELA_NO_TRUST=1`. Live sharing tests need disposable environments and must verify that shutdown removes mDNS names and Tailscale serve entries. Follow [AGENTS.md](https://github.com/lostcoords/parcela/blob/main/AGENTS.md) for the full project constraints.

## Write documentation

The [documentation index](https://parcela.run/docs) is the user entry point. Keep each page focused on one reader need, following [Diátaxis](https://diataxis.fr/):

- Tutorials produce a working result with expected observations.
- How-to guides solve a named task.
- Reference pages describe commands, fields, defaults, and limits.
- Explanations describe concepts and design choices.

Use direct instructions and the names in the CLI and configuration. Put a fact in one canonical page and link to it elsewhere. Retain historical release notes rather than rewriting them as current instructions.

Pages are Kiln Markdown views in `docs/app/views/pages/`. To add or move a page, update `docs/app/models/docs.rb`. Keep existing public routes when possible. Link pages by route, such as `/docs/cli#config`. The [site guide](https://parcela.run/docs/docs-site) covers the build and checks.

## Verify documentation changes

```sh
cd docs
bundle install && npm ci
bin/rails tailwindcss:build
bin/rails test && npm test
RAILS_ENV=production bin/rails kiln:build
```

The dashboard's `index.html`, `logs.html`, `login.html` and `ui.css` under `src/proxy/dashboard` are built from `lostcoords-ui` and compiled into the binary. After changing `scripts/dashboard/` or the gem, run `scripts/build-dashboard`. The Rails suite checks the generated files.

If you change runnable examples, also run their live suite. `scripts/check-live docs-example` verifies `examples/docs-demo`. The Claude Code installation block is checked by `tests/test_skill_install.py` through `scripts/check`.

Describe what you ran and any behavior you could not verify. A documentation build does not prove the app works. Do not publish, deploy, or change system configuration as part of verification.
