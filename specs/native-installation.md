# Testing a native installation

The default build includes local installation and the Rust edge. Use a disposable machine. The [release gates](native-ingress.md#delivery-and-release-gates) still apply. Keep an existing installation, its applications and its trust store separate.

## Reproduce the Linux check

On an Arch Linux x86-64 builder with KVM, QEMU, a matching kernel and TCP diagnostics modules, run the test as an ordinary user. Pass the signed Arch bootstrap and packages with their adjacent detached signatures. Use packages from a consistent snapshot. The script verifies the inputs against the Arch keyring, builds the default executable with the locked Cargo graph and boots an isolated RAM filesystem without a network card. Only the guest installer changes accounts or jobs.

```sh
scripts/check-install-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

For Git and jj move coverage, include their signed packages and runtime dependencies as in the [worktree checks](native-worktrees.md#verification). The [four-boot fixture](native-lifecycle-evidence.md) exercises interrupted installation and removal. The [clean core fixture](native-core-evidence.md) uses a previous native release build to check upgrades.

The [installed browser suite](native-rails-evidence.md) needs the listed browser and Ruby build prerequisites, 6 GiB guest memory and signed packages. Prepare the pinned archives as the ordinary builder user. The guest builds native extensions offline. It uses fresh profiles and its own CA.

```sh
(cd tests/fixtures/hmr && npm ci --ignore-scripts --no-audit --no-fund)
BUNDLE_IGNORE_CONFIG=1 BUNDLE_FROZEN=1 bundle cache --no-install \
  --gemfile "$PWD/tests/fixtures/rails/Gemfile" --cache-path "$PWD/target/rails-cache" --quiet
scripts/check-native-browser-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

## macOS verification status

The candidate stages the same executable under `/opt/parcela`. On macOS it uses LaunchDaemons, two non-login service identities, a generated policy at `/Library/Application Support/Parcela/machine.yaml`, and private state under `/private/var/db/parcela`. Enrollment checks a login's directory identity and grants directory access to that identity. A reused numeric UID must never inherit another user's permissions.

The edge LaunchDaemon uses the Interactive process type. Every application
request waits for the edge. Its TCP and Unix sockets do not carry XPC
transactions, so Adaptive scheduling cannot track those requests. The
issuer keeps launchd's default process type. A change to the edge job
requires a fresh checked handover of both sockets, even on the same port.
The installer handles that handover. Restarting only the executable
would retain the old job definition.

On macOS, the edge and user service also request the User Initiated
quality of service for their Tokio I/O and blocking workers. These
threads handle browser requests and verification. A failed scheduling
request leaves the worker on its normal schedule. This does not change
the issuer, CLI, run supervisor or project command configuration.

The [local upgrade and latency measurements](native-budget-evidence.md#installed-rails-comparison-on-apple-silicon)
cover one existing enrollment. Use `scripts/check-native-listener` and `scripts/check-native-trust-macos` on an unprivileged builder. Full provisioning requires a disposable Apple virtual machine and the two ordinary local accounts `parcelaalice` and `parcelabob`.

On an Apple silicon Mac, prepare two distinct native core archives from trusted builds. Keep each archive's `.sha256` file beside it. Pass the older archive first and choose a new output directory.

```sh
scripts/package-native --macos-guest "$PREVIOUS" "$NEXT" --extract-to "$GUEST_FILES"
```

The command checks both archives, compiles the test app and prints the two source revisions and four file digests. Compare those revisions with the builds you selected. Transfer the four files to the disposable VM and verify their digests before staging. Follow the ownership and per-boot approval instructions in [the guest test](../scripts/live/native-macos-guest.sh). The builder never creates the approval marker.

The guest checks both users' CA exports and compares the archived certificates after removal and reinstallation. It keeps `PARCELA_NO_TRUST=1` throughout. The [system trust procedure](native-ingress-issuer.md#mac-trust-status) requires separate approval and remains unverified.

## Inside a clean systemd guest

Stage a verified candidate as `/opt/parcela/staging/parcela`. The file and all its parents must be protected and owned by root. The guest already has local logins `alice` and `bob`. As administrator, inspect the plan, then apply it.

```sh
/opt/parcela/staging/parcela install --account alice --account bob --port 32443 --plan
/opt/parcela/staging/parcela install --account alice --account bob --port 32443
```

Omit the test port for the default 1443. An explicit 443 requires both loopback addresses to be free. A conflicting listener ends the plan. The installer never takes over someone else's job. It puts the executable in `/opt/parcela/bin`, links it into `/usr/local/bin`, writes the generated policy under `/etc/parcela` and starts the HTTPS socket, edge and issuer units. No external proxy, relay or developer login service is required. The edge and issuer run under distinct service identities. Root holds the offline CA and the installation journal.

For automation use `install --policy /absolute/protected/file.yaml` with the same administrator protections. Preview the same request with `--plan`. Use the [administrator input schema](schema/policy-v1.json). The generated `machine.yaml` is installer state. Omitted accounts remain enrolled. A minimal request looks like this.

```yaml
schema: 1
local:
  port: 32443
accounts:
  - login: alice
    streams: 32
    max_runs: 1
  - login: bob
```

## Working as an enrolled user

Start a fresh login to pick up the enrollment group. Run `parcela doctor` and compare the machine CA fingerprint with the administrator's record. For a custom trust file use `parcela trust --export`. For optional system trust follow the separate [terminal approval and removal procedure](native-ingress-issuer.md#explicit-trust-in-the-machine-candidate). Starting a project never requests trust.

`parcela --json doctor` reports `ready` and a suggested `next` action. Check `ready` even when the command succeeds. A stopped agent and optional system trust are normal on a fresh installation. The check leaves the agent stopped. It first checks both loopback addresses over TCP. Once the account has a reserved dashboard name, it verifies the TLS handshake on each address against the installation CA. It sends no HTTP requests and never signs a certificate or runs a project.

**Settings** and `doctor` show the current policy revision, issuer status, certificate expiry and account usage. An issuer check can be reused for one second. A frozen issuer prevents new certificates while existing ones can keep working. The system trust result covers the OS store only. Browsers can use their own trust store.

Closing runs count until the edge releases them. Stopped workspaces retain their names. Application streams count against the account quota. Dashboard requests have a separate allowance. Lower limits apply to new admissions, so usage can temporarily exceed the displayed limit. Stop an existing run or wait for a stream to close to make room.

The [small native example](../examples/native/parcela.yaml) serves only its `public` directory with Python 3. From a trusted copy of `examples/native` in a disposable guest, run `parcela init`, then `parcela up`. Open the returned address, edit `public/index.html`, refresh the tab and run `parcela down`. Keep private files and symlinks out of the served directory.

For your own project, use the [native project schema](schema/project-v1.json). Define foreground services and hooks here and leave one-off tasks in the project’s own tooling. This build rejects `tasks`, project sharing settings and wildcard routes.

If `parcela.yaml` already exists, use `parcela init` to review the project offline. This reads the nearest regular manifest within the current checkout. Nested Git or jj markers stop the search. It does not write files, contact an agent or read private settings. The plan lists services, command text, dependencies, readiness checks, hook timing, named ports, environment names and declared snapshot paths. Keep secrets out of commands. The review cannot verify external effects or runtime readiness.

For a new project, preview the configuration before writing. Replace the example with the project's foreground server and use an appropriate health check. Activate your usual tools in a terminal inside this checkout. A new `parcela up` saves the tool search path for this workspace. Declare other required inputs explicitly. Leave HTTP off workers.

```sh
parcela init --command './dev --host 127.0.0.1 --port "$PORT"'
parcela init --command './dev --host 127.0.0.1 --port "$PORT"' --write
parcela init
parcela up
parcela --json status --wait
parcela logs web
parcela ui
```

For a multi-service project, `parcela init --prompt` prints instructions to adapt the file. To inspect a stopped project in the dashboard first, run `parcela init --inputs` and then `parcela ui`. The private file is optional. The terminal remains the only launch path for [private Compose dependencies](native-compose.md). These require Linux and an explicit `DOCKER_HOST` in that file.

The first successful run reserves a unique URL for each HTTP endpoint. Use the full returned name and port. A local URL and its backend are reachable by trusted peers on this machine. Application authentication is still the project's responsibility. Each account's dashboard has its own origin and private login. Open the short-lived link yourself. Never send a launch URL, credential or raw log to another person or a chat transcript.

Use `parcela status --worktrees` to find siblings and their registration IDs without starting the agent. Use `parcela create signup` to prepare a sibling checkout without running code. Git uses a detached local HEAD, so commit the project configuration first. A jj workspace uses the current working copy. Use your VCS for another revision. Select a checkout with `-C PATH`. To address an existing registration by ID, use `-w ID` including when its path no longer exists. After moving a stopped checkout, repair any VCS links and use `parcela -w ID reconnect PATH`. See [verified moves and their limits](native-worktrees.md).

```sh
parcela -w "$WORKSPACE" status
parcela -w "$WORKSPACE" down --if-run "$RUN"
```

For a slow start, check `parcela status` or the dashboard. A missing listener, a readiness request that returns HTTP 403 and a failed worker check have different remedies. Inspect the reported service and its log. The readiness report omits response bodies. Once a check succeeds, the previous failure clears.

Use the [status contract](schema/README.md#reading-status) for automation. A readiness wait requires a supervisor heartbeat after the wait began. Each HTTP endpoint also needs a fresh acknowledgment from the edge for the same owner and listener. A plain `status` returns the current observation immediately. Repeated `up` and `status --wait` report a confirmed service failure with a workspace-specific log command. Healthy siblings can keep running. Restart the failed service in `parcela ui` when offered. A clean worker can complete, but a stopped HTTP service or a worker that exited before passing its check still requires attention.

Use the workspace and run IDs returned in JSON. A later run invalidates an earlier stop. A failed cleanup holds its lease until an explicit retry for that run. If a stop is pending while the edge is down, check status again when service returns. Missing ownership evidence requires inspection. Never delete the registry, ownership logs or data to force a fresh start.

### Set personal limits and storage

The [account file](schema/account-v1.json) is optional. In a clean account, an owner can put the following in `~/.config/parcela/config.yaml`. Use a real directory owned by the account with mode `0700` for `~/.config/parcela` and a private regular file with mode `0600`. The home directory and `.config` must also belong to the account and allow only the owner to write. Leave old settings in the [cutover inventory](native-cutover.md) until their owner reviews them.

```yaml
version: 1
max_runs: 1
data_location: home
```

Both settings are optional. The agent reads the enrolled home on each start. Shell overrides and checkout settings cannot select this file. `max_runs` must be between one and the administrator's limit. The personal limit counts reserved slots from the first pending start until a confirmed stop. **Settings** shows these slots separately from active runs at the edge. A reservation can outlive an edge restart. If a slot stays occupied, check `parcela status` and the logs for an unfinished stop. Reducing the limit leaves current runs alone. An invalid file blocks new starts. Use `parcela doctor` or **Settings** to check the file and limits. Existing runs can still be inspected and stopped.

`data_location` defaults to `installation`. Choose `home` to give each newly registered checkout its own `~/.local/share/parcela/workspaces/<workspace-id>/data`. Commands receive that directory as `PARCELA_DATA_DIR`. The registration keeps the choice across edits, moves and restarts. A different default never moves existing files. Logs, runtime state, snapshot archives and external services keep their usual locations. Check the workspace details in the dashboard or the `data_location` field in `parcela --json status`.

### Understand an interrupted operation

An existing run uses its original commands and private inputs. If you edit
`parcela.yaml` or change those inputs while the run is healthy, another
`parcela up` reports the existing URLs and any current grants. A warning
means the agent could not confirm the same configuration. No sharing
deadline changes. Review the files before the next start.

| Status reason | What to do |
| --- | --- |
| `preparation_pending` | Check `parcela doctor` and the edge in **Settings**. The account agent checks the reservation when it reconnects. No supervisor has reported a run. |
| `cleanup_uncertain` | Inspect the saved launch and supervisor records. To withdraw an active grant use `parcela -w ID unshare --if-run RUN` on the host. A mismatch blocks commands for that run. |
| `status_details_omitted` | The service report exceeded the display budget. Inspect `parcela -w ID logs`. |
| `teardown_active` | Inspect `parcela -w ID logs hooks_teardown`. Stopping this final hook can leave partial effects. |
| `retirement_pending` | If you ran a [final hook](native-worktrees.md#run-an-optional-final-hook), inspect its outcome first. Open **Projects** and choose **Finish retirement**. Review the ID and all URLs again. The edge may have already retired them. |

The unshipped account catalog uses version 4. It pins the exact launch
record before starting a supervisor. Activating an optional final hook
prevents another start on that registration. A separate retirement
decision commits before the account asks the edge to retire the names.
IPC version 12 keeps a private verification channel for each reused
local app connection. Each request still needs a new proof. The edge
and user service must run the same protocol. Upgrade them together.
Version 11 introduced per-request reuse checks. Version 10 added checkout
tool directories and withdrawal of one exact sharing grant.
Choose a project in **Projects** to see the URLs assigned to its checkouts.
A published local URL offers **Open** and **Copy URL** on the host. On a paired
device, the service says that it opens on the host and offers the networks
it can be shared on. An inactive name from an
earlier launch still counts toward the quota.
It has no service to open or share. If the inventory is unavailable, refresh
the view after the edge reconnects. A retirement request still binds every
reviewed reservation. Older agents cannot control a newer installation.
Earlier experimental catalogs are rejected.
The installer does not migrate or discard them. Use a fresh disposable
guest for this candidate.

### Investigate a slow local request

Under **Projects**, open the checkout, then open the web service’s
**Connection details**. Send a request to its local HTTPS URL and refresh
the dashboard. If the app has yet to reply, check the number of requests
waiting for their first byte and the longest current wait.

| Stage | What Parcela measures |
| --- | --- |
| Queue and dispatch | From the edge handling the request headers through admission, private socket dispatch and scheduling the first verification worker. The edge rejects over-quota requests immediately. |
| Connect and verify | Owner, lock and listener checks plus the TCP connection and accepted socket checks. Reused connections still need a fresh proof. |
| Wait for app | From the user service completing verification to its first read from the app. This includes forwarding, request upload and any queue in the app server before framework timing begins. |
| Time to first byte | All three stages combined. An informational response can supply the first byte. |

**Slowest** shows all stages of one request. **P95** is calculated
independently for each stage, so those numbers may come from different
requests. The table covers up to 128 recent local responses per live
binding. Requests that end without a byte have no completed sample.
DNS, TLS setup, browser scheduling and download time are outside this
measurement. Compare simultaneous direct and HTTPS probes under the same
load. An application log alone cannot account for the full elapsed time.

Only local HTTP app traffic contributes. Upgrades, the dashboard and
shared traffic are excluded. The user service keeps durations and reuse
counts in memory without paths, headers, payloads or visitor records.
The measurements are available only to the authenticated owner dashboard.

### Private LAN test

Only the optional Linux `native-lan` build accepts a private interface and
per-account permission. See the [isolated sharing guide](native-lan.md)
for provisioning, browser approval, trust and withdrawal. Running `up`
always starts locally.

### Optional headless and private access

On Linux, use the [headless agent policy](native-headless-boot.md) for
approved accounts that must be available at boot. The optional
[private dashboard and app guide](native-private-access.md) covers
terminal pairing, explicit sharing and withdrawal in the disposable
candidate. Treat installed app supervision and remote connectivity as
separate checks. Never give a device enrollment key to an account agent.
For a read-only review site on the same device, follow the
[Linux inbox guide](native-review-control.md#install-the-inbox-in-a-disposable-machine).
This requires a separate unprivileged service identity.

### Optional private inputs

Select the project's runtime in your terminal and run `parcela up` inside its checkout. A new local start saves the eligible directories on `PATH` for this workspace. Repeating `up` while it's running keeps the existing choice. After a version change, stop the run, select the new version and start again in the checkout.

The owner agent checks the physical source directory. A browser start or an invocation from another checkout uses only the selected workspace's saved list. If no list exists, the default is `/usr/local/bin:/usr/bin:/bin`. An explicit private `PATH` overrides the list and project settings. The CLI never uses a project's tool path to run the agent, the edge or the installer.

Parcela resolves symlinks and skips relative, missing, duplicate and untrusted directories. Each physical directory and its parents must belong to root or the enrolled user. Linux rejects group and public write access, even for private groups. macOS also checks ACLs and permits the administrator group to maintain tools. The ordered list can contain up to 128 directories in 32 KiB. Parcela stores it in an owner-only file keyed by workspace ID. The dashboard reports the choice without displaying directories. A changed list invalidates an outstanding approval. If a saved directory disappears or you reconnect a moved checkout, start the stopped app from its own directory. If a custom stop is still pending, restore the original directories and inputs, then retry `parcela -w ID down --if-run RUN` first.

A project has a private `HOME`, temporary directory and cache. Commands default to `LANG=C.UTF-8`. A project or a private input can override the locale. Commands run as the developer and can still read that developer's files. Shell functions, agent sockets and exported credentials stay out of the default command environment. A shim may need settings from the login home. Use the installed runtime directory if that happens. For explicit settings, use `parcela init --inputs` from a configured checkout. This registers the checkout and prints the owner-only path to `environment.json`. It runs no project commands. Both `parcela --json status` and the dashboard show the path.

Create the file as the enrolled user with permissions 600 and no symlinks or hard links. The optional [private JSON object](schema/inputs-v1.json) holds up to 128 unique variable names in 32 KiB. A string sets a literal value on **every** project command, including hooks and probes. A null removes a variable, even if a service supplies a default. A custom PATH must contain only existing absolute directories. For example, adapt these values to a test account.

```json
{
  "PATH": "/opt/my-tools/bin:/usr/bin:/bin",
  "APP_MODE": "development",
  "OLD_SETTING": null
}
```

Project `env` entries can reference an input with `${APP_MODE}`. Missing references stop startup before setup. Values supplied by the owner are literal, including any dollar signs. The dashboard confirmation lists variable names. Changes invalidate an outstanding start approval. To apply edits, stop the old run and start a new one. Keep the approved file and checkout available for recovery and any custom cleanup.

All trusted project commands can read and print their environment. Keep credentials out of the manifest, command arguments, logs and screenshots. Review each checkout before granting it access to any private input. Never use production secrets.

## Inspect retained storage before setup

The account agent looks in the enrolled owner’s `~/.local/share/parcela/resources` directory. A new workspace cannot start, run setup or restore a snapshot over a match from an earlier installation. Match by project ID, full source path or stable directory identity. A worktree rename alone cannot bypass the check.

For `retained_data`, open **Start** on the stopped checkout in the local dashboard. Inspect each resource, its original source path, any archived data directories, external databases and volumes. Check the setup hook for references to existing data. Only choose **Use empty data** if a new, independent workspace is intended. The confirmation reserves a new private data directory. It neither edits the retained paths nor authorizes a setup run. Until setup is complete, a changed match list requires another review. This includes a first start with no setup command. If the directory already exists, check its contents and use **Keep workspace data** to acknowledge the updated list. The directory and existing files stay in place. Start remains a separate action.

For unmanaged storage the owner can record a retention notice. It is an inventory warning only. Place one private regular file named `<sha256>.retained` next to the managed resource records. The name is the lowercase SHA-256 of its exact bytes. Use a private regular file with one link owned by the account, shorter than 64 KiB. The five required JSON fields are `schema` (1), `project` (stable ID), `source` (absolute path), `checkout_identity` (the exact recorded `born:INODE:NANOSECONDS` or `device:DEVICE:INODE` identity in decimal) and `data` (absolute storage path). The agent never opens those locations from the notice. A malformed notice blocks new setup until the owner repairs the inventory. No storage discovery is possible for unrecorded external data.

## Ownership and failure boundaries

```mermaid
flowchart LR
  CLI["Owner CLI"] -->|"Peer credentials"| Agent["Account agent"]
  Browser["Local browser"] -->|"HTTPS on loopback"| Edge["Machine edge"]
  Edge -->|"Name and binding"| Issuer["Restricted issuer"]
  Agent -->|"Enrollment proof, observed runs"| Edge
  Edge -->|"Session-bound channel"| Agent
  Agent -->|"Control origin"| Dashboard["Packaged dashboard"]
  Agent -->|"Pin launch and retirement"| Catalog["Account catalog"]
  Agent -->|"One per run"| Owner["Supervisor"]
  Owner -->|"Project user"| App["Foreground service"]
  Agent -->|"Verify connected socket and owner"| App
  Agent -->|"Checkout identity"| Data["Account data inventory"]
```

The machine allocates names and ports before setup. The supervisor registers each process before the command runs. The agent reports observed endpoints. The edge publishes an HTTP route only with a matching assignment and current authority. A replacement agent must revalidate the run. A stopped local bookmark can show a way back to the dashboard. It cannot run a command. Following an external link to the dashboard requires a separate user action before the signed-in client loads.

## Changing or removing the installation

Use `install --plan` with the intended options before applying a change. Stop affected runs before an upgrade, disabling an account or removal. A maintenance fence blocks new reservations without blocking stop or release. Re-run the same plan after interruption. When `resuming` is true, `pending_stage` identifies the step recorded by the installer. A null stage means there is no outstanding work in the journal after this command. The `retirements` list identifies the source, destination and current status of each directory move. A status of `lost_on_reboot` applies only to a vanished Linux runtime directory. An interrupted listener handover rolls back before a new attempt. Resolve ownership or artifact conflicts before proceeding.

An initial plan marks new state and runtime paths with `<new-enrollment>`.
The installer allocates a separate ID for each new login when it records
the operation. A resumed plan and the completed report show the actual
paths. Existing logins keep their paths.

On Linux, check `boot_changes` for existing account agents that will
restart or lose boot activation. Each entry names the service, its unit
file and its enablement link. Check the proposed accounts and files for
new boot services. See [boot activation](native-headless-boot.md).

An active run blocks maintenance only when the change affects its
enrollment. A blocked `install --plan` or `uninstall --plan` exits with
an error and shows the inventory and affected logins. With `--json`,
read `preview`, `blocking_accounts` and `unknown_active_accounts` from
the error on standard error. An enrollment missing from the installed
policy still blocks a machine-wide change. The command never asks an
account agent for project names, paths or commands.

Ask each listed owner to run `parcela status` outside a project and
check which workspaces need to stop. The owner can use
`parcela -w ID down --if-run RUN` for the exact run. Repeat the plan
before continuing.

- `install --disable alice` retires the enrollment and retains its private state.
- `install --reenroll alice` issues a new identity with empty state.
- `install --rotate-intermediate` replaces the signing intermediate under the existing root.
- `uninstall --plan` lists affected resources. `uninstall` withdraws owned services and preserves source and data. If an embedded device was enrolled, review [sign-out and interrupted removal](native-tailnet-enrollment.md#remove-the-installation) even after private access was disabled. System trust removal needs separate confirmation with the exact archived fingerprint.

The ordinary local build keeps private networking and PR execution disabled. Trusted Linux projects can opt into [private Compose dependencies](native-compose.md). The optional Linux network builds require explicit administrator policy and user consent. The [evidence log](native-ingress-evidence.md) separates tests of individual components from installed behavior. This procedure does not authorize cutover on a real machine.
