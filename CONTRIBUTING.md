# Contribute to Parcela

The default Cargo build includes the CLI, Rust HTTPS edge, certificate issuer, user service and dashboard. Each enrolled OS account runs its own projects. Network sharing and private reviews require separate build features and administrator approval. See the [release checks](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-evidence.md) before drawing conclusions about platform support.

Read [the working agreement](https://github.com/lostcoords/parcela/blob/main/AGENTS.md) and [Architecture](https://parcela.run/docs/architecture) before changing who owns a process, file or listener. Use jj in this repository. Preserve other workspaces and uncommitted changes.

## Find the code

| If you're changing | Start here |
| --- | --- |
| Installation, enrollment or service ownership | `src/machine/install` and `src/machine/policy` |
| CLI, account operations or recovery | `src/machine` and `src/machine/account` |
| The dashboard | `src/machine/account/dashboard` and `tests/fixtures/hmr/check-dashboard.mjs` |
| Service dependencies, readiness or shutdown | `src/environment/supervisor.rs` |
| HTTPS, route changes or streaming | `src/ingress` and `specs/native-ingress-contract.md` |
| Private access | `transport/tsnet`, `auth/browser` and `specs/native-private-access.md` |
| Disposable PR previews | `src/review` and `specs/native-review-control.md` |

Project settings describe how an app starts and where it writes data. An administrator decides which accounts and networks may participate. Only the owner can choose to share a running service. Keep those decisions separate.

## Build and check code

Install Rust with Clippy and rustfmt, a C compiler, Git, jj, Python 3 and Node 24 or newer.

```sh
cargo build --locked
scripts/check
scripts/check-native
```

`scripts/check` runs `cargo fmt --check`, Clippy with warnings denied for all targets, the Rust tests and the Python suite. `scripts/check-native` checks the guest examples, the private ingress feature on Linux x86-64 and the live proxy fixture.

The fixture opens two HTTPS origins with a temporary CA. It changes one route 100 times while the other carries HTTP/1.1, HTTP/2, WebSockets and server-sent events. It verifies that withdrawing a route closes its streams. The fixture uses account IDs. To check permissions, use real guest logins.

For a randomized parser failure, replay `PARCELA_FUZZ_SEED` from the report. Increase `PARCELA_FUZZ_ROUNDS` for a longer run. The Stress workflow repeats the suites on Linux and macOS. To include live runs in coverage, export the environment from `cargo llvm-cov show-env --export-prefix` before building, run the suites and use `cargo llvm-cov report`.

## Verify the installation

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

## Write documentation

Choose the task a reader needs to finish. A tutorial gives them a result they can check. A how-to guide solves one problem. Keep defaults and command syntax in reference pages. Explain the reasons behind a design where the reader first encounters the tradeoff.

Edit the Markdown views under `docs/app/views/pages`. Register new pages in `docs/app/models/docs.rb`. Link to the page that owns a fact, keep public routes stable and leave historical release notes intact.

## Build the dashboard

Cargo embeds the checked-in dashboard assets. Building Parcela alone needs no UI tooling.

To edit the templates or shared controls, use [Bun](https://bun.sh/) and a trusted `../lostcoords-ui` checkout with its Ruby and npm build dependencies installed. The 0.31.0 build was verified at `c892edc25387`. Run these commands from the Parcela repository root.

```sh
(
  cd src/machine/account/dashboard/ui
  bun run kit
  bun run build
  bun run check
)
(cd tests/fixtures/hmr && npm ci --ignore-scripts)
PARCELA_NO_TRUST=1 node tests/fixtures/hmr/check-dashboard.mjs
```

`bun run kit` builds the sibling's npm package into the ignored `ui/.lostcoords-ui/` and installs it as a local Bun workspace using the frozen lockfile. Repeat it after kit source edits, then run `bun run build` and `bun run check`. The build reads the local workspace without changing the sibling's `dist/` or registering a global link.

Edit the shells and component templates in `ui/`. Include the generated HTML, CSS, fonts and notices in the change. After a kit version change, update the workspace version in `package.json`, refresh `bun.lock` with `bun install` against the new local build, and regenerate `ui/AGENTS.md` with `bunx lc-check --agents` from that directory.

The dashboard loads without a JavaScript framework or external resources. Keep account data out of the templates. The browser clones controls and sets text and properties in `app.js`. Edit `style.css` for the dashboard layout. The native dialog keeps the current review and its one-use approval together.

## Verify documentation changes

Use the [site guide](https://parcela.run/docs/docs-site) to run the Rails, JavaScript and browser checks.

Run the example you changed. The installation guest runs `examples/native`. Include skipped checks in your report. Publishing requires separate approval.
