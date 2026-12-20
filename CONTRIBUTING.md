# Contribute to Parcela

First, identify the build you're changing. The default Cargo build runs the published CLI with Caddy. The `native` feature builds the replacement with a Rust HTTPS proxy, a separate certificate issuer and one user service per enrolled OS account. Keep both builds working until the [release checks](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-evidence.md) pass.

Read [the working agreement](https://github.com/lostcoords/parcela/blob/main/AGENTS.md) and [Architecture](https://parcela.run/docs/architecture) before changing who owns a process, file or listener. Use jj in this repository. Preserve other workspaces and uncommitted changes.

## Find the code

| If you're changing | Start here |
| --- | --- |
| Installation, enrollment or service ownership | `src/machine/install` and `src/machine/policy` |
| Native CLI, account operations or recovery | `src/machine` and `src/machine/account` |
| The native dashboard | `src/machine/account/dashboard` and `tests/fixtures/hmr/check-dashboard.mjs` |
| Service dependencies, readiness or shutdown | `src/environment/supervisor.rs` |
| HTTPS, route changes or streaming | `src/ingress` and `specs/native-ingress-contract.md` |
| Private access | `transport/tsnet`, `auth/passkey` and `specs/native-private-access.md` |
| Disposable PR previews | `src/review` and `specs/native-review-control.md` |
| The published CLI and Caddy integration | `src/cli` and `src/proxy` |

Project settings describe how an app starts and where it writes data. An administrator decides which accounts and networks may participate. Only the owner can choose to share a running service. Keep those decisions separate.

## Build and check code

Install Rust with Clippy and rustfmt, Git, jj, Python 3 and Node 24 or newer. The published CLI tests also expect Caddy 2, curl, OpenSSL and lsof on `PATH`.

```sh
cargo build --locked
scripts/check
scripts/check-native
```

`scripts/check` runs `cargo fmt --check`, Clippy with warnings denied for all targets, the Rust tests and the Python suite. The native checks run Clippy and the library tests with the replacement enabled. Their proxy fixture treats any call to Caddy as a failure.

The fixture opens two HTTPS origins with a temporary CA. It changes one route 100 times while the other carries HTTP/1.1, HTTP/2, WebSockets and server-sent events. It verifies that withdrawing a route closes its streams. The fixture uses account IDs. To check permissions, use real guest logins.

For a randomized parser failure, replay `PARCELA_FUZZ_SEED` from the report. Increase `PARCELA_FUZZ_ROUNDS` for a longer run. The Stress workflow repeats the suites on Linux and macOS. To include live runs in coverage, export the environment from `cargo llvm-cov show-env --export-prefix` before building, run the suites and use `cargo llvm-cov report`.

## Verify the native build

Select the smallest installed test that exercises your change. Start with the [guest requirements](https://github.com/lostcoords/parcela/blob/main/specs/native-installation.md) and read each script's usage for signed inputs. An installation test needs a disposable machine.

| Change | What to check |
| --- | --- |
| Command environment and account policy | `scripts/check-install-vm` exercises two logins, private inputs and recovery. |
| Install, upgrade or uninstall | `scripts/check-native-core-vm` and `scripts/check-native-lifecycle-vm` take a trusted previous binary. Exercise the new archive with `--archive`. |
| Linux listener ownership | `scripts/check-native-listener` checks socket activation and the process behind a port. |
| Browser controls and TLS | Follow the native job in `.github/workflows/check.yml`. Use a fresh headless profile with the fixture CA. |
| Private access and schemas | On Linux x86-64, `scripts/check-native --private` needs Go and Python's `fastjsonschema`. Use `transport/tsnet/check --edge` for the embedded transport. |

Keep installation, trust and network changes out of ordinary developer sessions. Set `PARCELA_NO_TRUST=1` for terminal tests. Use disposable directories, private state and explicit ports. Leave an occupied listener in place. A test that publishes a service needs its own authorization and a check that access ends after withdrawal.

Record the revision, platform, build features, test results and gaps against the [acceptance contract](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-contract.md). Say when a test uses simulated device identity or PR approval. Keep those results separate from live verification.

## Verify the published CLI

Run the live suites from the repository root. They use ports 30000 through 32767 and a temporary CA.

```sh
scripts/check-live
scripts/check-live docs-example
scripts/check-live recovery --case owner_crash
```

Use `--output DIR` to retain JSON reports and `--caddy PATH` to choose a binary. `--jobs N` divides ports among concurrent workers. The suites use `target/debug/parcela` or the equivalent path under `CARGO_TARGET_DIR`.

| Suite | Prerequisites and scope |
| --- | --- |
| `dashboard` | Set `PARCELA_PLAYWRIGHT_MODULE` for Chromium interactions. Select a browser with `PARCELA_CHROMIUM_EXECUTABLE` and save screenshots with `PARCELA_DASHBOARD_ARTIFACTS`. |
| `updates` | Local installer fixtures check concurrent refreshes, unchanged app processes and preservation of the CA and listener. |
| `upgrades` | Set `PARCELA_UPGRADE_BINARY` for an older local CLI. Otherwise the suite downloads the previous two releases or the tags in `PARCELA_UPGRADE_FROM` from GitHub. |
| `recovery` | Replay a crash with `PARCELA_CHAOS_SEED`. Set `PARCELA_CHAOS_ROUNDS` to change the number of attempts. |
| `compose` | Requires Docker. The suite also checks refusal of Compose versions before 2.24.4. |
| `sharing` | Verifies domain routing on loopback and checks cleanup after `down` and `--no-share`. |

### Check more than one login or device

On Linux, `scripts/check-accounts` runs two accounts behind a shared Caddy proxy. It needs unprivileged user namespaces, subordinate UID and GID ranges, `ip` and `setpriv`. The test keeps state, ports and dashboard sessions separate.

`scripts/check-sharing` runs Avahi, D-Bus and Caddy in private namespaces. Install the Avahi daemon, publishing and resolution tools, a working `.local` resolver, `dbus-daemon` and the Tailscale CLI. The test uses a local substitute for the Tailscale daemon to check Serve lifetimes. It can also test an upgrade with `PARCELA_UPGRADE_BINARY`.

Only on an authorized test network, use `scripts/check-devices CLIENT --lan-ip ADDRESS` with a disposable Linux server and a trusted SSH client that has Python 3 and `.local` resolution. The client reads a temporary CA for the check. Verify approval, revocation and mDNS cleanup. The optional `--tailscale` flag publishes a temporary page on the default node and compares Serve state before and after. It requires separate approval.

For relay and trust changes, `scripts/check-relay-vm` boots a networkless Arch guest. Use the signed packages listed in the script. Include Avahi and libdaemon to test relay sharing, browser approval and cleanup after a crash.

## Write documentation

Choose the task a reader needs to finish. A tutorial gives them a result they can check. A how-to guide solves one problem. Keep defaults and command syntax in reference pages. Explain the reasons behind a design where the reader first encounters the tradeoff.

Edit the Markdown views under `docs/app/views/pages`. Register new pages in `docs/app/models/docs.rb`. Link to the page that owns a fact, keep public routes stable and leave historical release notes intact. If an older command still ships, label the build that uses it.

## Verify documentation changes

Use the [site guide](https://parcela.run/docs/docs-site) to run the Rails, JavaScript and browser checks. Rebuild the published dashboard with `scripts/build-dashboard` after changing `scripts/dashboard` or its UI kit. The Rails suite checks the generated files under `src/proxy/dashboard`.

Run the example you changed. `scripts/check-live docs-example` covers the published demo. The native installation guest runs `examples/native`. The Python tests in `scripts/check` exercise the Claude Code installation snippet in a sandbox. Include skipped checks in your report. Publishing requires separate approval.
