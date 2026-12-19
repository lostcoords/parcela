# Changelog

## 0.14.0 - 2026-12-19

### Before upgrading

- Run `parcela down` in each running HTTP checkout, upgrade the CLI, then run `parcela server refresh` once per account. Start each checkout again with the intended sharing flags. Use `parcela up --detach --no-share` for local access only. The new server refuses to replace an older server while its HTTP owners are running.
- Sign in to the dashboard again with `parcela ui`. LAN browsers with older hostname-only approvals must pair again. Linux LAN sharing requires Avahi and `libavahi-client.so.3`.
- Use `--no-share` without other sharing flags. It still overrides saved defaults and environment variables.

### Changes

- Recover the private SQLite registry after an interrupted owner write. Reading status can now complete a pending rollback.
- Inspect per-route publication and failure reasons in the dashboard, `parcela status` and `parcela doctor`. The account server now owns all Caddy configuration updates.
- Set `sharing.lan_alias` to distinguish devices sharing the same project name. Linux operators can install an optional shared LAN relay on port 443.
- Use a dedicated Tailscale Service for stable per-account names. This optional integration requires operator-managed DNS, grants and certificates. Existing loopback HTTP bridges remain supported.
- Try the experimental `parcela server reviews` viewer for one private GitHub repository on Linux x86-64. A reviewer signs in and confirms the exact revision before Parcela launches an offline VM. Keep it disabled until you have verified your GitHub App and access policy.

## 0.13.0 - 2026-12-18

- Use `parcela server` to check this account’s local HTTPS server, state directory and dashboard. It starts automatically for HTTP environments and `parcela ui`. Existing `parcela proxy` commands still work.
- List open pull requests on Linux with `parcela server inbox` or refresh the dashboard using a repository-scoped GitHub App. Set `github.inbox_file` only after updating the CLI and server. Older versions reject the new key.
- Documentation now covers wildcard DNS, account routing and the optional Linux account setup. Heading links stay visible below the header.

## 0.12.0 - 2026-12-18

Manage worktrees, routes and service health from the local dashboard. Open a stopped local URL to review the worktree before starting it. Visiting a link never runs project commands.

### Before upgrading

- Stop existing Tailscale shares before upgrading. Start them again with the new proxy to use the readiness and expiry checks on Unix socket targets.
- Saved sharing defaults now apply to primary checkouts only. Enable `sharing.previews` to include previews. Explicit sharing flags replace the saved set. A plain restart keeps the current sharing settings.
- Use a separate wildcard domain and loopback port per account on shared machines. If you tried the unreleased `sharing.domain_prefix` option, stop those runs and remove it from your account configuration first.
- Run `parcela ui` to sign in. Each link works once and expires after five minutes. Dashboard sessions end after 12 hours or a proxy restart. Approve only trusted local apps. Their scripts can read project logs and control environments.
- `parcela init` now requires `--command` for an unknown server or custom JavaScript script. Only recognized Vite and Next.js scripts receive server flags automatically. Review the result with `--dry-run`.
- Use an argument list such as `command: [bin/rails, test]` for tasks that accept extra arguments. Shell strings still work without extra arguments.
- `parcela ls` is an alias for `status`. Use `relay install` and `relay uninstall` for the optional system relay. The hidden `proxy install` and `proxy uninstall` aliases have been removed.
- `parcela context` reports a startup plan. Unregistered checkouts have no environment ID or runtime directory.

### Worktrees and services

- Create a branch and start it with `parcela create signup --new-branch feature/signup --up`. Use `--branch` for an existing local branch. Without `--up`, creation leaves the checkout stopped. Inferred names get the first available suffix.
- Reserve names with `register`, reconnect a moved checkout with `register --reconnect ENV`, and inspect cleanup, Git changes and retained data with `rm --dry-run`.
- Inspect branches, logs, health checks and active routes in the dashboard. Change account preferences, review browser access requests and deny pending requests. Switch between worktrees at the same path in the widget without passing on a query or fragment.
- Restart one eligible service with `parcela restart SERVICE`. Use `parcela wait` to follow readiness for one run.
- Set a preview lifetime with `--ttl 30m`, review idle private previews with `status --idle 2h`, or cap simultaneous runs with `limits.environments`.
- Use `parcela init --prompt` to get setup instructions for a coding agent. New examples cover shared PostgreSQL with a database per worktree, isolated queues, SQLite snapshots and file uploads.

### Sharing and review

- `parcela sharing` shows which settings apply. Require browser approval on domain routes with `sharing.pair_domains`, or select a personal Tailscale daemon with `sharing.tailscale_socket`.
- With the optional front proxy fallback, `parcela bookmark HOST` lets the operator confirm a stopped worktree from a terminal. It requires the existing registration and matching saved domain settings.
- The optional GitHub inbox requires a pinned repository, allowlisted reviewer IDs and a dedicated fine-grained read token in `github.token_file`. The CLI does not reuse a personal GitHub login.
- Experimental offline PR previews on Linux x86-64 require KVM, QEMU, a trusted review image and explicit confirmation of an approved revision. An optional GitHub App reports preview availability. Its check does not approve code or certify tests.

### Fixes

- A failed domain listener leaves other routes available. The proxy retries while status withholds unavailable URLs.
- Recovery remembers completed setup hooks, validates saved process identities and reports next steps after an interruption. For eligible pre-reboot runs, status gives an explicit command to release stale reservations.
- Restart checks the tool environment before stopping a working app. Readiness verifies listener ownership again after a reload. Named ports skip sockets still in TIME_WAIT.
- `parcela doctor` identifies the executable, installation method and proxy version. Switching between builds of the same version keeps the proxy and dashboard sessions. Use `parcela proxy refresh` to switch explicitly.
- Relay installation and removal verify the original account and port. On Linux, an HTTPS-only relay stops when another service occupies port 80.

## 0.11.0 - 2026-12-05

### Added

- `parcela rm --data` also deletes the environment's runtime directory, with its `data`, logs and cache, once its registration is gone. A plain `rm` still keeps it. It works with `--prune`, refuses a running environment as `rm` does, and refuses a directory that is not a private directory you own or that a process still holds. Output and JSON say what was deleted and how much, instead of where the data was kept.
- `parcela rm --orphans` lists the runtime directories no registered environment owns, the ones a plain `rm` left behind, with each one's size, last modification and the name and checkout of its last run. `rm --orphans --data` deletes them. Before, nothing showed or removed them once their environment was forgotten, and they built up unseen: on one Mac, 18 of them held 18 GB, 16 GB of it a single SQLite database. Only directories directly under `environments/` named by an environment ID are considered, symlinks are never followed, and it refuses when the registry cannot be read.
- **Environments** in an app page's debug menu lists every worktree of that page's project, not only the page's own environment, with Start, Restart, Stop and Logs on each, so switching worktrees on and off no longer means opening `parcela-dashboard.localhost`. Another project's environments still need the dashboard.
- Clicking a running worktree's row in the debug menu opens the same path on that worktree in the same tab, with the menu still open on the same tab, size and position. **Open** still opens it in a new tab.
- Start works on a worktree Parcela found but nobody has started yet, in the debug menu and on the dashboard. It runs `parcela up --detach` in that checkout, which registers it. Before, such worktrees showed as `not started` with no button until `parcela up` ran there from a terminal.
- `parcela doctor` notes orphaned runtime directories and their total size, and points at `parcela rm --orphans`. JSON reports them as `orphaned_data`.

## 0.10.1 - 2026-11-23

### Added

- `parcela config set env.command 'mise env --json'` gives every service, hook and task the tool versions its checkout pins. Parcela runs the command in the checkout whenever an environment starts or a task runs, and adds the JSON object of variables it prints, so a `PATH` it prints replaces the inherited one. Parcela's own variables and `env` in `parcela.yaml` still win. `direnv export json` or any command that prints such an object works too. Unset by default, so nothing changes until you set it.

### Fixed

- With `env.command` set, Start and Restart in the dashboard no longer run a project under the tool versions of the shell that started the proxy. A proxy started while Ruby 4.0.9 was active kept 4.0.9's directory on its `PATH`, so after the checkout moved to 4.0.10 its prestart hook ran under 4.0.9 and Bundler could not find the project's gems, while `parcela up` from a shell worked. The same applies to environments `autostart` starts at login.

## 0.10.0 - 2026-11-15

### Added

- `parcela relay install --lan` drops the `:1443` from shared `.local` URLs. After a password prompt it redirects ports 443 and 80 on the LAN interface to the proxy's LAN listener, which serves only environments started with `--lan`: a pf anchor under `com.apple/*`, reloaded at boot by a launchd daemon. It uses plain `rdr`, so your own pf filter rules still apply, and works for other devices only. On this Mac itself the port-less `.local` URL does not connect: pf does not redirect the machine's own connections to its LAN address. Use `<name>.localhost` there, or `<name>.local:<proxy port>`. macOS only; on Linux it refuses, and `.local` URLs keep the port. `--interface` picks the interface. It refuses when something already answers on port 443 at that interface's address, and skips port 80 when something answers there. pf checks the rules before the password prompt, and a failed install removes what it put in place and shows pf's error. `parcela relay status` shows the installed redirect, and `parcela relay uninstall` removes it with the relay. Restart LAN-shared environments to update their URLs. Verified live from an iPhone and from another host on the LAN.
- Device pairing for `--lan`. A device that opens a `.local` name gets a page that waits for approval on this machine, instead of the app. Approve or revoke it on the dashboard at `parcela-dashboard.localhost`, or with `parcela devices`, `parcela devices approve ID` and `revoke ID|--all`. Approval holds for the `.local` name the device opened, through a `Secure`, `HttpOnly`, `SameSite=Lax` cookie whose token Parcela keeps only as a SHA-256 hash. An approved device is as trusted as this machine: its requests reach the app as loopback requests, without `X-Forwarded-For`, `Forwarded`, `X-Real-IP` or similar headers, Caddy's or the device's, and with `X-Forwarded-Proto` and `X-Forwarded-Host`, so apps need no change. Unapproved devices never reach the app. Tailscale and `--domain` shares are not gated and still pass the client's address. Verified live through the port 443 redirect: an iPhone (Brave on iOS) got the waiting page, was approved here and reached the app, and another host on the LAN got the waiting page.
- A phone can download this computer's root certificate from the LAN. Every `.local` name serves `/_parcela/certificate`, a page with the certificate's SHA-256 fingerprint and install steps for iPhone, Android and desktop browsers, and `/_parcela/ca.crt`, the root certificate in DER as `application/x-x509-ca-cert`, both without pairing. The waiting-for-approval page opens with a one-tap download of the certificate and a link to that page, and checks for approval in the background instead of reloading. `parcela trust --fingerprint` prints the same fingerprint to compare. Neither path works over plain `http://`, so the first visit still shows the browser's warning. Certificate trust on a phone is not verified working yet: after the root was installed on an iPhone, Brave on iOS still showed the `.local` page as not trusted. The cause has not been investigated.

### Changed

- Approved devices get the debug menu on LAN names too, read-only: that environment's name and state, and a Certificate section with a download button and a link to the install steps. No actions, logs, other environments or dashboard link, and its paths are behind the device gate. `parcela config set badge false` turns it off there too.
- `--lan` always requires pairing. Devices that could open a LAN share before now see the pairing page once per `.local` name until approved.

### Fixed

- A restarted or upgraded proxy puts its own routes back as soon as an environment owner still running an older release republishes its own, instead of up to a second later. Those owners republish whenever they rebind or their readiness or listeners change, so restart environments after upgrading.

## 0.9.3 - 2026-11-13

### Fixed

- Dashboard: on a phone, each environment's URL fits on its own line with its buttons below, instead of breaking letter by letter under the status badge.
- After `project` changes in `parcela.yaml`, `parcela down` and `parcela rm` work again from the checkout. Before, `up` said to remove the old registration, `rm` said to stop it first, and `down` refused with the same message as `up`. `status`, `logs` and `url` work too, and `up` says to stop the old run only while it runs.

### Changed

- Dashboard: built on lostcoords-ui 0.10.0.
- Updated rusqlite to 0.42, serde-saphyr to 2, sha2 to 0.11, signal-hook to 0.4 and the other dependencies to their latest releases. Snapshot checksums are unchanged.

## 0.9.2 - 2026-11-13

### Fixed

- A running environment no longer stops when Parcela cannot check its processes for 30 seconds, as on a busy or throttled machine where `ps` keeps missing its deadline. Its URLs are off until the checks work again, then come back with the same processes. A start that cannot be checked still fails. `lsof` now has a deadline too, and a command that times out is named in the message.
- An app that is slow to answer its health check no longer flickers to `unknown` in the dashboard, `parcela ls` and the badge. The supervisor checks health in the background while someone is looking and answers from the latest check, and the inventory asks every supervisor at once.
- A service whose `stop` command failed can be stopped again: `parcela down` retries the command as `parcela.yaml` has it now, so fixing it is enough. A retry right after the failure no longer reports `owner still exists`.
- When the proxy's own process died but Caddy kept running, every app's pages failed with `502` and nothing restarted it. Supervisors now notice within two seconds and start the proxy again, which takes over the running Caddy.
- After the proxy restarts or is upgraded, routes are back within a fraction of a second instead of about two seconds of `503`s. Environments started by an earlier release still take up to two seconds.
- The badge script is found in a page with many inline scripts or styles without spending seconds of CPU on it.
- The supervisor no longer logs `owner reply failed: Broken pipe` when a caller stops waiting for its answer.

### Added

- `parcela up` and `parcela doctor` refuse Docker Compose older than 2.24.4 for a `compose` service. Those releases silently ignore the port overrides Parcela writes, so two environments would publish the same host port.
- `parcela doctor` lists problems from the last day's logs: proxy errors and what each environment's supervisor reported, with counts.

## 0.9.1 - 2026-11-13

### Changed

- Dashboard: icon buttons show their name on hover and keyboard focus, a row links to its logs, and the tab icon matches the site's. Built on lostcoords-ui 0.9.3.

## 0.9.0 - 2026-11-10

### Added

- The `parcela` badge and debug menu now appear on `.localhost` and domain pages without a script tag. The proxy adds the script to top-level page loads, reusing the page's CSP nonce and never relaxing its policy. Assets, API calls, WebSockets, frames and `curl` reach the app unchanged. `parcela config set badge false` turns it off.
- The badge is now a small icon. Drag it to any edge of the window, or use the arrow keys while it has focus.
- A stopped environment's URL shows a page with its state and a Start button, and reloads once the app answers, instead of plain text. Requests that are not page loads still get a plain `503`.
- The panel is dark, its controls are icons, and what your app opened appears above the environments only when there is something to show, instead of in its own tab.
- On domain names the menu is read-only: this environment's state and links to the project's other running environments, with no actions, logs or opened files. While `badge` is on, `/_parcela/` on a domain name no longer reaches the app.

### Changed

- The dashboard is now at `parcela-dashboard.localhost`, which is reserved in place of `parcela-ui.localhost`.
- The docs site and dashboard use `lostcoords-ui` 0.9.1, and the Get started button uses the darker brand colour so its white text is readable.
- The dashboard is rebuilt: dark, in the site's colours, one list grouped by project with running environments first and stopped ones collapsed, and Open, Logs, Start, Restart and Stop on each. It has its own logs page. Its CSS is served only on its own origin.
- An environment whose supervisor died now shows `interrupted` if it left processes running, with Start to take them back, and `stopped` if it left nothing. `unknown` remains for a supervisor that cannot be reached for another reason.

### Removed

- The dashboard's iframe workspace. Apps open at their own URLs.

### Fixed

- The dashboard no longer marks an environment without a URL as "You are here".
- Page loads abandoned while an app hangs no longer pile up until the proxy runs out of file descriptors and the badge's injector stops for good. A load ends when its client leaves, at most 64 run at once with 16 per app, and the proxy's listeners survive running out. An app sending an endless response head no longer uses up the proxy's memory.
- The badge's tag no longer lands inside a script containing `</scripty>` or after an empty comment such as `<!-->`.
- `proxy.log` no longer grows without limit: Caddy logs warnings and errors only, and the proxy cuts the file to its last 1 MB once it passes 16 MB.

- On macOS the dashboard cut `/_parcela/widget.js` and other large responses off at the socket buffer, so the debug menu never loaded.

## 0.8.0 - 2026-11-07

### Added

- `parcela config` keeps this machine's settings in `~/.config/parcela/config.yaml` (`$XDG_CONFIG_HOME`, or `PARCELA_CONFIG`), with `list`, `get`, `set`, `add`, `remove`, `unset` and `path`.
  - `sharing.domains` and `sharing.domain_port` share every environment on the machine under its own domains, so a repository no longer names one host's domain. They apply only to projects with an HTTP service; `--domain` and `PARCELA_DOMAIN` override them.
  - `sharing.lan`, `sharing.lan_ip` and `sharing.tailscale` share every run on the machine, for a remote dev box reached over the LAN or tailnet. `--no-share` still turns sharing off for a run.
  - `proxy.port` moves a running proxy and puts the old port back if the new one is taken. `proxy.caddy` names the Caddy binary. `trust: false` stops `up` from offering to trust the CA.
  - `telemetry`, `updates` (like `PARCELA_NO_UPDATE=1`), `worktrees.directory` (where `create` puts checkouts) and `ports.backend` (the backend port range).
- `--domain` is repeatable and `PARCELA_DOMAIN` takes a comma-separated list, so one run can be shared under several domains on the same loopback port. Runs saved with one domain keep working after an upgrade.
- `parcela autostart enable` starts again, at login, the environments that were running when the machine went down, shared as their last run was. It installs a per-user LaunchAgent or systemd user unit and needs no password. Environments stopped with `down` stay stopped.
- `parcela relay install` works on Linux, with systemd socket units running `systemd-socket-proxyd` as the user.
- `parcela trust --remove` untrusts the CA, and `parcela trust --export` prints the certificate to install on phones and other computers.
- `parcela up --detach` shows a progress line with the elapsed time and the processes it is waiting on, in a terminal.
- `CLICOLOR_FORCE` and `FORCE_COLOR` keep colors when output is piped. `NO_COLOR` still wins.
- A "How it works" page in the documentation draws the pieces, names, requests, sharing and lifecycle.

### Changed

- `parcela proxy install` and `uninstall` are now `parcela relay install` and `uninstall`, with `parcela relay status`; the old names still work. The relay is a system service in front of the proxy, not the proxy itself.
- The debug menu on an app page lists, starts, stops and shows logs for that page's own environment only, so a script in one app cannot see or stop another. **Manage all** opens the menu on `parcela-ui.localhost`, which manages every environment.
- `parcela telemetry enable` and `disable` save the choice in the host config, so it applies to every state directory. A choice saved in `telemetry.json` by an older release still applies until then.
- Errors and notices show the command to run in cyan.
- `parcela config` lists keys in columns, with each unset key's default.
- `parcela --help` lists everyday commands first, with shorter descriptions.
- `ls`, `status` and the checkout view show paths under the home directory as `~/…`.
- `parcela doctor` suggests `parcela open` when the environment already runs, and `parcela autostart` and `parcela relay` say how to turn them on.
- Ready environments check their processes and listeners every 2 seconds instead of every 200 ms, and the proxy renews routes every second with a 5-second lease. One idle environment spawns about 7 times fewer `ps` and `lsof` processes.
- Commands check whether a running proxy needs updating without taking its lock: about 1 ms instead of 5 ms per command.

### Removed

- `sharing` in `parcela.yaml`. A domain names one machine's front proxy, so it is now a host setting. A file that still has `sharing` loads, so environments it started can be stopped after upgrading, but the block is ignored with a warning that names the `parcela config add sharing.domains` command to run instead.

### Fixed

- `parcela relay status` reports the port the installed relay forwards to, read from its service file, not the current state directory's proxy port, and says when they differ.

## 0.7.6 - 2026-10-31

### Added

- `parcela browse TARGET...` offers http(s) URLs, `file://` URLs or absolute file paths to the browsers showing the environment. Processes get it as `BROWSER`, so tools that open a browser (letter_opener, Python's `webbrowser`, `xdg-open` where it honors `BROWSER`) hand the URL or file to Parcela instead of a browser on the machine running the server. Set `BROWSER` in `env:` to keep another browser. Pages on `.localhost` names that include the debug menu offer it in a toast; LAN and domain names never serve what the environment opened. URLs on the environment's own host open as paths on that host; opened files and the page assets beside them, never dotfiles, are served without scripts.
- A debug menu for development pages. Include `<script defer src="/_parcela/widget.js"></script>` and a `parcela` badge appears in the top-right corner on `.localhost` names. **Opened** lists what the app opened, with per-item removal and Clear all, kept per browser. **Environments** lists every project and worktree, stopped ones included, with Open, Start, Stop, Restart and Logs for registered ones. Actions never apply share settings from the proxy's environment. **Logs** tails each process with highlighting, a line filter and wrapping. The panel expands to the window or opens as a full page at `/_parcela/`.

### Changed

- The debug menu replaces 0.7.4's collapsed side tab, and loads from the app's own host instead of `parcela-ui.localhost`.
- Proxy protocol 5 routes `/_parcela/` on `.localhost` app hosts to Parcela; LAN and domain names leave it to the app. The proxy refreshes on the next regular command.

### Fixed

- The widget survives libraries such as Turbo that replace `<body>` without rerunning head scripts.
- `parcela logs` and the menu's Logs read only the end of a large log instead of the whole file.
- The proxy starts without the `PARCELA_LAN`, `PARCELA_TAILSCALE`, `PARCELA_DOMAIN` and `PARCELA_DOMAIN_PORT` settings of the shell that started it.

## 0.7.5 - 2026-10-28

### Added

- Interactive installed CLIs check for a stable release at most once a day. Shell-installer updates ask before installing, then resume the original command with the new CLI; Homebrew and Cargo installs show a notice. Piped commands, JSON, internal owners, and shutdown commands never check or prompt. `PARCELA_NO_UPDATE=1` disables release checks.

### Changed

- CLI upgrades refresh an older running proxy automatically, preserving application PIDs, generations, setup/prestart hooks, the CA, and the existing front door. Concurrent CLI invocations perform one replacement. A stopped or newer proxy stays unchanged. `parcela proxy restart` is no longer an upgrade step.
- The installer passes maintenance to the newly installed CLI. `parcela upgrade --state-dir DIR` forwards the selected state directory.

## 0.7.4 - 2026-10-28

### Added

- `parcela ui` prints the local dashboard URL. The dashboard shows searchable environments, service links, and process states, with an iframe workspace and direct navigation for apps that block framing.
- An optional dashboard script adds a collapsed side tab to local apps. The panel supports keyboard closing, focus return, and a current-environment marker. It does not transform app responses or relax their CSP.
- `status --current` shows the current checkout's detailed status, as plain `status` did before.

### Changed

- `parcela status` shows an overview across registered projects and worktrees, with URLs and a marker for the current checkout. Inside a project it also includes unregistered worktrees, so finding another environment no longer requires changing directories.
- `status --current` and `--workspace ENV status` keep the detailed environment response. Plain `status --json` now returns the overview envelope with `workspaces` and `unregistered`; scripts reading `.state` must select an environment. Bare `parcela` keeps its detailed checkout view.
- Proxy protocol 4 adds the read-only loopback dashboard at the reserved hostname `parcela-ui.localhost`. Run `parcela proxy restart` after upgrading. The dashboard is excluded from shared LAN, Tailscale, and domain routes.

## 0.7.3 - 2026-10-28

### Added

- `up --domain DOMAIN` also serves each service at `<name>.DOMAIN`, in plain HTTP on `127.0.0.1:1480` (`--domain-port`), for an HTTPS proxy you run in front with a wildcard certificate. `PARCELA_DOMAIN` and `PARCELA_DOMAIN_PORT` work like the flags, and `PARCELA_SHARE_HOSTS` includes the domain names. Forwarded headers from loopback reach the app. Proxy protocol 3: run `parcela proxy restart` after upgrading.
- Project-level `sharing.domain` and optional `sharing.domain_port` defaults for `up` and `restart`. CLI and environment settings override the project.
- `up --no-share` and `restart --no-share` disable all sharing for a local-only run.

### Fixed

- Route renewal no longer fails for a service with two or more ports on lsof 4.99.7, which aborts on a comma-separated port list. Parcela passes one `-iTCP` per port.

## 0.7.2 - 2026-10-28

### Fixed

- `up --tailscale` skips tailnet HTTPS ports that another process already listens on at the machine's tailnet address, such as a host-network proxy on 443. Before, `tailscale serve` retried that bind forever and the shared URL failed TLS.

## 0.7.1 - 2026-10-28

### Fixed

- Unknown configuration fields now suggest checking the spelling and upgrading Parcela if the configuration requires a newer release.
- `up` and `down` can reconcile a run left behind by a reboot when the filesystem device number changed but the ownership lock's inode did not. Recovery requires every recorded process to belong to a previous boot; replaced locks and control sockets remain protected.

## 0.7.0 - 2026-10-26

Create a named test checkout through Parcela, then seed, snapshot and reproduce its declared data without copying a live SQLite file or touching another environment.

### Added

- `parcela create NAME` creates and registers a Git worktree or jj workspace without starting services. `--directory` chooses where, `--revision` pins source and `--from` restores a named data snapshot.
- `parcela snapshot NAME` saves a stopped environment's declared data under an immutable name, with consistent SQLite backups and checksums. `parcela restore NAME` fills only a fresh data directory and never overwrites existing data.
- `data.files` and `data.sqlite` explicitly select environment-owned snapshot content. Seed and external data export/import commands remain project-defined tasks.

### Changed

- `parcela task` runs in any registered environment, including one from `create` that never started.
- `doctor` honors `--workspace`, and reports an HTTP proxy's protocol difference as a warning instead of a failure, as startup does.

### Fixed

- Parcela closes inherited non-stdio descriptors on startup. Previously, parallel launchers could inherit a temporary listener and keep an unrelated proxy port occupied inside Parcela or Caddy.
- Proxy startup waits for transient ownership-lock probes instead of failing when a simultaneous status check briefly holds the lock.
- Watcher-only `doctor` checks a live shared proxy's compatibility, matching startup refusal.
- `restart` validates changed service sets and HTTP-only flags before stopping the predecessor or forgetting setup completion.
- An abandoned jj workspace no longer hides live checkout inventory or blocks creating another workspace. Its missing root is reported and omitted.

## 0.6.0 - 2026-10-25

SDK watchers, workers, and other non-HTTP services can run as an environment without a dummy web server. Existing HTTP configurations work unchanged.

Before starting a watcher-only environment in an existing installation, restart the shared proxy with the new binary using `parcela proxy restart`. This briefly interrupts environment URLs, but does not restart their processes.

### Added

- Watcher-only environments. `parcela up` supervises services without `http`, with hooks, command health checks, logs, restart, and shutdown, without starting the proxy or changing trust. URL commands report that no HTTP URL exists. A running older proxy must be restarted with the new binary before sharing its registry with these sessions.

### Changed

- `install.sh` skips Caddy with `PARCELA_SKIP_CADDY=1`, which replaces `PARCELA_SKIP_BACKENDS`.

### Removed

- The warning that a relay installed by 0.4 does not redirect port 80, in `parcela proxy status` and `parcela doctor`. Run `parcela proxy install` again to add the redirect.
- Redirects from the docs pages that the site redesign merged, like `/docs/installation/`.

### Fixed

- `parcela trust` refuses to change system trust without a terminal, before creating state or starting the proxy. `trust --print` still works in scripts.

## 0.5.2 - 2026-10-20

### Fixed

- A running environment no longer stops when one check of its processes or listeners is slow, as on a loaded machine. Before, one `ps` or `lsof` call over its time limit stopped every service, with `backend control command timed out`. It stops only when checks keep failing for 30 seconds.

## 0.5.1 - 2026-10-20

### Changed

- `parcela rm` removes a `compose` service's containers and network, and lists the volumes it keeps.
- `parcela upgrade` always installs the latest release unless `--nightly` is given, instead of staying on nightly for a nightly or locally built binary. `--stable` is gone.

### Removed

- `parcela url --service NAME`. Use `parcela url NAME`.
- Migrations for registries from before 0.1.0.

### Fixed

- A `compose` service's volumes and networks with a fixed `name` are now each environment's own. Before, two environments shared them, so two databases could run on one data directory. `external` volumes and networks stay shared.
- Parcela reads the Compose file with the `env` from `parcela.yaml` that needs no port, like `COMPOSE_ENV_FILES`, as `docker compose up` does. A Compose file that requires such a variable failed before anything started.
- `parcela proxy restart` replaces a running proxy that this Parcela cannot read, such as one from 0.4. It failed because that proxy still held the port.

## 0.5.0 - 2026-10-20

Databases and other containers can come from the project's own `docker-compose.yml`, with their own containers, volumes, ports and URLs in every environment, next to native apps. `parcela.yaml` files from 0.4 work unchanged.

### Added

- `services.<name>.compose` runs containers from the project's own Docker Compose file next to native apps: `compose: {file: docker-compose.yml, services: [postgres]}`. Each environment gets its own Compose project, so its own containers, network and volumes, and a leased loopback port for every port the containers publish, as `PARCELA_PORT_<SERVICE>`. The Compose file needs no changes: an override in the environment's runtime directory replaces its host ports and drops `container_name`. Hooks and tasks get `COMPOSE_PROJECT_NAME` and `COMPOSE_FILE`, and the Compose file's default override file applies as with plain `docker compose`. `compose.http` gives a container that serves HTTP its own HTTPS URL, readiness check and sharing, or the environment's own URL for an app that runs entirely in Docker. `parcela doctor` checks the file and services. See [compose](https://parcela.run/docs/configuration#compose).
- `services.<name>.stop`: a command that stops what a service started outside its own processes, like `docker compose stop` for a `docker compose up` service. It runs on every stop, after the service's dependents and before its SIGTERM, even if the service already exited or Parcela crashed. A failed one leaves the environment interrupted until `down` runs it again. A `compose` service sets it for you.
- `parcela completion <shell>` prints shell completions. `parcela open [SERVICE]` opens a URL in the browser, and `url [SERVICE]` prints one service's URL.
- `-w`/`--workspace` takes an environment's name, URL, hostname or ID. `-C` is short for `--path`.
- `readiness_timeout_seconds` in `parcela.yaml` sets how long `up` and `restart` wait for the services, instead of 60 seconds.
- `parcela upgrade` reruns `install.sh` for an install.sh install, staying on nightly or stable unless `--nightly` or `--stable` says otherwise. For Homebrew and `cargo` installs it prints the command to run instead.
- Parcela sends anonymous usage data: the command, flag names, exit code, a duration range, version, OS, install method and a random install ID, never paths, names, URLs or values. Nothing is sent before a one-time notice. `parcela telemetry disable`, `DO_NOT_TRACK=1` or `PARCELA_TELEMETRY_DISABLED=1` turns it off, and `PARCELA_TELEMETRY_DEBUG=1` prints the event instead. See https://parcela.run/docs/telemetry/.

### Changed

- `status` and `ls` answer in about 80 ms instead of 400–800 ms: the supervisor answers requests while it waits, and `status` gets the process list in one reply.
- Errors name the next step for a missing `parcela.yaml`, an unstarted checkout, an unknown environment and a renamed project. `proxy status` and `doctor` flag a 443 relay installed without port 80.
- The proxy records a protocol number, so releases that share it take over its proxy quietly.
- The proxy redirects plain HTTP on its port to HTTPS. `parcela proxy install` also relays port 80 when it is free, so `http://name.localhost` opens the environment. Run `parcela proxy install` again to add it to an existing install, then `parcela proxy restart`.
- `up` and `proxy status` suggest `parcela trust` only while the certificate authority is not trusted. `proxy status --json` reports it as `trusted` instead of the always-false `browser_trust_verified`.
- Rerunning `install.sh` over an earlier version says so and how to finish the upgrade. The FAQ shows how to upgrade each kind of install.
- Documentation centers on getting started, app configuration, parallel worktrees, and troubleshooting. Older guide URLs redirect to retained sections.
- The repository moved to `github.com/lostcoords/parcela` and the Homebrew tap to `lostcoords/tap`: `brew install lostcoords/tap/parcela`. The old addresses redirect.
- The website moved to `https://parcela.run`: the landing page at the root, the docs under `/docs/`, and `install.sh` and the schema at `https://parcela.run/install.sh` and `https://parcela.run/schema/v1.json`. `parcela init`, `parcela upgrade` and the schema's `$id` use the new addresses. `parcela.davafons.com` no longer serves the site.

### Fixed

- `up --detach` no longer gives up after the readiness timeout while a long `setup` or `prestart` hook is still running; it waits for the owner, which does not count hook time.

## 0.4.0 - 2026-10-19

Parcela runs each environment's processes itself, so Process Compose is no longer needed; only Caddy is. `parcela.yaml` does not change. Before upgrading, run `parcela down --all-projects` and `parcela proxy stop`: environments and a proxy started by 0.3 or earlier cannot be stopped, taken over or reached by 0.4.

### Added

- `up --lan` and `up --tailscale` (and `restart`) also serve one environment to other devices: at `.local` names on the LAN through mDNS, or on the tailnet through `tailscale serve`. `PARCELA_SHARE_HOSTS` lists the shared hostnames for a dev server's host check.
- `--lan-ip` picks the LAN address for `--lan`. Both refuse a public address. `PARCELA_LAN=1` and `PARCELA_TAILSCALE=1` work like the flags.
- `parcela proxy install` on macOS makes URLs portless (`https://hello.localhost`): launchd owns 127.0.0.1:443 and relays each connection to the proxy as you. `uninstall` removes it, and refuses a user name that could change the service it installs.
- The first `up` in a terminal trusts Parcela's certificate authority when it is not trusted yet, behind the system password prompt, once per authority. Never without a terminal; `PARCELA_NO_TRUST=1` turns it off.
- `http.wildcard: true` sends every subdomain of a service's host to it, for subdomain-per-tenant apps.
- `hooks.teardown` runs on `parcela rm`, for example to drop the environment's database. A failed teardown keeps the environment registered.
- `parcela logs --follow` streams new lines from every process, or one.
- `parcela logs` works after `down` too, until the next run: each process writes to `log/processes/<name>.log` in the runtime directory, cut to `<name>.log.1` past 16 MB.
- Colors on a terminal: help, errors, and a color per process in `parcela logs`. `NO_COLOR` turns them off.
- `-d` is short for `--detach`.
- `install.sh` also installs Caddy into `~/.local/bin` when no supported version is on `PATH`, checking the download against its release checksums; `PARCELA_SKIP_BACKENDS=1` installs only Parcela. It checks Parcela's own download the same way, on macOS too, prints how to add `~/.local/bin` to `PATH` instead of editing shell profiles, and lists the files it wrote. `--help` lists its options.
- Nightly builds of `main`: `install.sh --nightly` installs the newest one. Builds other than a release tag report the commit in `--version`, like `0.3.0+20261019.4fed620`.
- A JSON Schema for `parcela.yaml` at `https://parcela.davafons.com/schema/v1.json`, generated from the parser. `parcela init` adds the line editors use to find it.

### Changed

- Parcela supervises the processes: each runs with `bash -c` (or `sh -c`) in its own process group, starts once its dependencies are ready, and stops in reverse dependency order, SIGTERM then SIGKILL after 10 seconds. Until the environment is first ready, a failed hook, an exited HTTP service or a process that exits nonzero stops `up` at once and names it, instead of waiting for the readiness timeout. Foreground `up` prefixes each line with its process's name.
- If an owner dies, the next `up`, `down` or `recover` adopts its processes by their recorded birth identity, and `down` stops ones that outlived it instead of refusing.
- `status --json` process states are exactly `pending`, `running`, `stopping`, `restarting`, `completed`, `exited` and `skipped`, instead of Process Compose's names.
- The proxy listens on one HTTPS port, and URLs leave it out when it is 443. `--port` accepts any port the system lets a normal user listen on.
- If the proxy dies while environments run, they start it again within a few seconds. `parcela proxy stop` still stops it for good.
- `restart` picks up added, removed and renamed services; `down` and `up` are no longer needed for that.
- `up` on a ready environment prints its URLs and exits 0, like `docker compose up -d`.
- Clearer errors: a readiness timeout says what each service answered, a busy `--backend-port` names its holder, and an unknown service or task lists the valid names.
- Shorter, Docker-style help and messages. `--help` lists the global options in their own section.
- On macOS, sockets live in the per-user temporary directory instead of `/tmp/parcela-<uid>`, so another user cannot block Parcela by creating that directory first.

### Removed

- Process Compose: the hidden `--process-compose` option, `parcela doctor`'s Process Compose check, `child_pid` in `status --json`, and `log/process-compose.log`. A detached owner's `owner.log` holds process output only until the run is first ready.
- The forwarded "standard ports" proxy mode and its port-80 listener.
- `status --all`; use `ls`.

### Fixed

- Readiness checks stop once a service is ready, so they no longer fill its log.
- `--backend-port` also refuses a port another program holds on `0.0.0.0` or `[::]`, naming the holder before anything starts.
- Long branch and workspace names are cut to fit a hostname, ending in a short hash, instead of failing `up`.
- An `up` interrupted or killed before it launched anything no longer leaves the environment stuck as starting: Ctrl-C during startup stops it cleanly, and the next `up` or `down` releases its ports.

## 0.3.0 - 2026-10-18

`parcela.yaml` has a new format, version 1. Files written for 0.2 or earlier need rewriting, and `parcela doctor` links to the new format. The [configuration reference](https://parcela.run/docs/configuration) shows the new format.

### Added

- `hooks.setup` runs once in each new environment and `hooks.prestart` on every `up`, after the services they `depends_on` and before every other service. A failed hook stops `up`. `up --setup` and `restart --setup` run setup again.
- Services take `depends_on`, `working_dir`, `env` and, without `http`, a `healthcheck` command. Dependencies wait for readiness.
- `PARCELA_DATA_DIR`, `PARCELA_ENVIRONMENT_NAME` and `PARCELA_PRIMARY_DIR`.
- Top-level `x-` keys are ignored, for YAML anchors.
- `curl -fsSL https://parcela.davafons.com/install.sh | sh` installs the latest release and names Caddy or Process Compose if either is missing.
- `examples/rails-postgres`, and a tutorial app with a SQLite database per environment.

### Changed

- One format: `version` and `project` are required, and every service is a mapping under `services` with a `command`. HTTP services declare `http: {healthcheck, subdomain}`; the one without `subdomain` gets the environment's URL. `parcela init` writes this format.
- Tasks take a shell `command` instead of `argv`. Arguments after `--` are appended.
- `parcela logs` without a service prints every service and hook, each line prefixed with its name.

### Removed

- The top-level short form (`web: bin/dev`), `workers`, `default_service`, `environment` (now `env`), `inherit_environment`, `shutdown_timeout_seconds` and the `process_compose` pass-through.

### Fixed

- `parcela doctor` names the right Process Compose tap (`f1bonacc1/tap/process-compose`) and links each backend's install page.

## 0.2.0 - 2026-10-18

A smaller CLI and a faster proxy.

### Changed

- `parcela status` lists each service and worker process; `parcela services` is removed.
- `parcela ls` also shows this project's jj workspaces and Git worktrees that were never started, with the URL they would get; the `workspace` commands are removed.
- `parcela doctor` reports the same configuration error as `up`; `parcela config check` is removed.
- `parcela up` takes back control of services left running after Parcela's supervising process died. `recover` and `context` are hidden.
- Foreground `up` prints `✓ <name> is running at <url>` and no longer shows Process Compose debug lines.
- `--human` is removed; text is the default on a terminal.

### Fixed

- Two simultaneous first `parcela up` runs no longer fail with "unsupported registry schema 0".
- The proxy refreshes routes in about 85 ms with five running environments, down from about 1.2 s, so routes no longer come close to their 3-second expiry under load.

## 0.1.0 - 2026-10-17

First release. Run every checkout of a project as its own local environment, at its own HTTPS URL, in parallel. Needs Caddy 2 and Process Compose 1 on `PATH`.

### Added

- `parcela init` writes a one-line `parcela.yaml`, guessing the dev server command from `package.json`, Rails or Django.
- Short-form manifests: `web: <command>`, a `services:` map of commands, `workers:` for unrouted processes and `ports:` for named non-HTTP ports. The full schema still works.
- Several HTTP services per environment, each at its own hostname, with `PARCELA_SERVICE_<NAME>_URL`, `_HOSTNAME` and `_PORT`.
- `parcela up` registers the checkout itself. The main checkout gets the project URL; linked jj workspaces and Git worktrees get their workspace or directory name, or `--name`.
- A background HTTPS proxy on the no-sudo port 1443, started by the first `up`. `parcela proxy start|stop|restart|status` manage it, and `--port` saves another port.
- `parcela trust` installs Parcela's local CA after saying what it changes; `--print` only prints the certificate path.
- Named ports (`ports: [db, redis]`) export `PARCELA_PORT_<NAME>`, distinct per environment and kept across restarts.
- `parcela ls`, `down --all`, `down --all-projects`, `rm` and `rm --prune`.
- `parcela restart`, `status`, `services`, `logs`, `url`, `task` for tasks in `parcela.yaml`, `run` for one literal command as the web service, `recover`, `context`, `workspace` and `config check`. `parcela skill` prints the bundled agent skill.
- `parcela doctor` checks backends, configuration, state and the proxy, and names the next step.
- Aligned text on a terminal and JSON when piped or with `--json`.
- Prebuilt binaries for macOS and Linux with a shell installer.

### Removed

- Workspace transfer, checkpoints and SQLite streaming. Manifests with a `transfer:` key are rejected.
- `--test-profile` and the raw proxy listener flags; a saved port profile replaces them.

### Fixed

- Environments whose supervisor and services all died (for example after `kill -9`) no longer block `up` and `down`.
- Services listening on `localhost`, `[::1]` or a wildcard address are accepted when they belong to the environment.
- Unix sockets live in `/tmp/parcela-<uid>`, so long home or state paths work.
- Backend ports come from 20000–29999 instead of the OS ephemeral range, so other programs cannot take them before a service binds.
