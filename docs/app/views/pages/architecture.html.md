# Architecture

Parcela runs on the machine where you start it. The project defines commands, dependencies and data policy. Parcela manages the processes and their addresses. The [released CLI](#ownership) uses Caddy for TLS and routing.

## Native installation under development

The replacement has one administrator-provisioned HTTPS listener for the machine. It binds both loopback addresses on port 1443 by default. The administrator can choose port 443 if it is free. The browser talks to a Rust proxy that checks the requested name and account assignment. A separate issuer signs certificates for reserved names. The administrator holds the root key. Trust requires a separate decision at the terminal.

![The machine proxy handles HTTPS. Each enrolled account runs its own agent, dashboard and project processes.](../diagrams/native-ownership.mmd)

In an existing project, `parcela init` reads the nearest configuration within the checkout. It shows the declared commands, readiness checks, variable names and snapshot paths offline. Use `parcela init --inputs` to register a stopped checkout and locate its private settings. An owner who needs no private settings can start directly with `parcela up`.

The account agent reserves names and ports with the edge and records the exact launch in its private catalog before starting setup. A supervisor runs the project's commands under the developer's identity. The agent checks which process owns each backend socket before sending a request. Starting another worktree changes only its own routes. The dashboard uses a separate origin and asks for confirmation before starting a stopped checkout. A bookmark alone cannot run a command.

Use `parcela status --wait` to wait for a fresh report from the supervisor and confirmation of the current HTTP routes. The HTTP service without a subdomain owns the main workspace URL. The local dashboard offers **Open** and **Copy URL** for each published address, even while a sibling restarts. The agent keeps the verified listener and open streams of a healthy service if another exits between supervisor reports. A service can restart only when its dependencies meet their startup checks again. On a paired device those addresses would lead to the wrong computer. They appear as **Host only** there.

The owner can set a lower run limit in `~/.config/parcela/config.yaml` and choose home-directory storage for new checkouts. The agent counts pending starts and closing runs in the same transaction that reserves the next run. The edge also enforces the administrator's limit. Each workspace keeps its original data location across a move or a change to the account defaults.

Owners can inspect Git worktrees or jj workspaces on demand in the dashboard. The local dashboard can register a verified sibling or create a Git worktree at a reviewed commit. Both the CLI and the dashboard check the committed project ID and configuration before creating a detached Git worktree. They verify the file again before registration. New worktrees stay stopped. Creating a jj workspace can record uncommitted edits, so use `parcela create NAME` in the terminal.

An administrator can preview a policy change with `parcela install --plan`. On Linux the plan lists existing boot services that would restart or be removed. If active runs block the operation, the plan names the affected logins. Each owner can use `parcela status` to find and stop their own runs. Project paths and commands stay private.

When an administrator changes the HTTPS port, stopped reservations use the new port. In **Routes**, inactive names from earlier launches still count toward the account limit. Retirement shows every reserved local URL, including services dropped from the current project. The edge checks that list again when the owner confirms. If a reply is lost, the owner can review the same registration and finish retirement. Source and data stay in place.

An optional final teardown hook requires a separate local confirmation. It can delete data with the owner's authority. The supervisor reserves a run slot without ports or routes. Once that run is activated the registration can only stop and retire. Recovery never replays a final hook.

The candidate is for disposable test machines. The ordinary build stays on loopback. Optional Linux builds support an [administrator-selected private link](https://github.com/lostcoords/parcela/blob/main/specs/native-lan.md) and a [single embedded device](https://github.com/lostcoords/parcela/blob/main/specs/native-private-access.md). Each app starts locally. The owner can grant one service a private address on one network, approve each browser and revoke access while the app keeps running. A failed publication or unconfirmed withdrawal appears in **Issues** with a link to **Manage access**. The local route keeps its own health status. The owner's visitor list shows the last HTTP status the edge received from the app for that browser. Only the visitor can confirm the page worked on their device.

![The private dashboard requires terminal approval and a passkey. A separate owner decision admits each app visitor.](../diagrams/native-private.mmd)

An approved account agent can start at boot. Its dashboard uses the device name. A trusted terminal opens a short pairing window. The owner compares the browser code and network identity there. Later sign-ins require the passkey and the same approved peer. An app gets a separate Service name or an operator-managed domain. The proxy removes its own credentials before forwarding to the app. The paired dashboard marks loopback addresses **Host only**. After explicit sharing, open the published address from **Manage access**. Even a paired browser needs app approval.

The [review service](https://github.com/lostcoords/parcela/blob/main/specs/native-review-control.md) can run under its own OS account on the Linux x86-64 candidate. The administrator can enable a read-only inbox on the existing private device with one exact hostname and certificate. Only the selected owner sees the dashboard link. The edge checks the private peer and serves the control site over HTTPS. The review service keeps the GitHub App credentials.

The isolated Linux launch test adds a separate wildcard site, a pinned VM image, an emulator and one durable slot to the service. A crash leaves the slot occupied until an administrator confirms the exact interrupted run on a later boot. An independent maintainer must approve the exact revision on GitHub and agree to run its scripts in the browser. The service verifies the selected Git objects and revokes the source token before booting the VM.

![The review service checks consent and GitHub approval. The private edge sends only approved browser requests to an isolated guest.](../diagrams/native-review.mmd)

The app opens on a fresh preview site. The trusted inbox keeps **View preview** and **Stop** available to the launching session across refreshes. Closing the app tab leaves the VM running. Stopping the VM ends network access. Code already delivered can still run in the browser.

The [browser test](https://github.com/lostcoords/parcela/blob/main/specs/native-review-control.md#reproduce) uses real VMs with simulated GitHub and network identities. A [separate private repository test](https://github.com/lostcoords/parcela/blob/main/specs/native-review-github.md) verifies read-only access and rejects an unapproved PR. The installed dashboard cannot launch a PR.

See the [installation test guide](https://github.com/lostcoords/parcela/blob/main/specs/native-installation.md) and [release checks](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-evidence.md) for current coverage. The remaining sections describe the released CLI.

## Ownership

Each running environment has its own supervisor, called its **owner**. HTTP environments using the same state directory share one [Parcela server](/docs/cli#server) and its Caddy process. The first HTTP environment or `parcela ui` starts that server under the calling OS user.

A machine can share the CLI executable and run a separate server per user. Dashboard actions run with that user’s permissions. Each server has its own registry, TLS keys and loopback listener. An optional [front proxy](/docs/shared-machines#route-a-shared-domain) routes external requests to the right account by hostname.

![The environment owner runs the services and updates routes. The shared proxy supervises Caddy.](../diagrams/ownership.mmd)

The owner records its generation in SQLite and requests a refresh on a private Unix socket. Only the account server loads configuration into Caddy. Stopping a checkout leaves the shared proxy running. The project chooses which files and databases to keep under `PARCELA_DATA_DIR`.

| Component | Responsibility |
| --- | --- |
| CLI | Finds configuration, selects an environment, and renders text or JSON. |
| Registry | Stores projects, environments, sessions, names, and port leases in SQLite. |
| Environment owner | Holds the ownership lock, runs the process graph, records state, and handles lifecycle requests. |
| Parcela server (shared proxy) | Runs the dashboard, supervises Caddy and refreshes routes for running environments. |
| Caddy | Terminates TLS and routes requests using private configuration, storage, and an admin socket. |
| Project | Defines commands, dependencies, hooks, and external effects in `parcela.yaml`. |

## Checkout and data ownership

`create` delegates checkout creation to the repository's VCS, then registers its preview identity. By default the environment stays stopped. With `--up`, the CLI finishes registration and optional snapshot restoration before handing the created manifest and workspace to the detached startup path. It uses the same readiness checks and sharing policy as `up` and never prompts to trust a CA during creation. `discovery` remains read-only. Source creation and data restoration are separate operations; failures retain any created checkout with an explicit error rather than deleting source.

Registration records a directory identity in the account registry. On filesystems with creation times, the inode and creation time survive a rename. When a checkout moves, `register --reconnect` takes the same locks as a snapshot, checks the directory, project and stopped state, then updates the path in one transaction. A path reused by another directory cannot inherit the saved identity. Older registrations acquire this protection on their next registration or ordinary startup at the original path.

Snapshot policy is parsed from `data` in `parcela.yaml`. It is not serialized into the supervised graph: the proxy and environment owners need process configuration, not permission to copy data. Snapshot metadata stores the data policy separately. `snapshot` and `restore` take the environment's restart, owner, and task locks and require a stopped session. Data is staged in a private directory and published with an atomic no-replacement rename. SQLite uses its backup API, never a live main-file/WAL copy.

The CLI accepts only standard input, output, and error as inherited descriptors. Before starting threads it closes other inherited copies, so a caller's temporary socket or ownership lock cannot survive in Parcela or its children.

## Startup and readiness

`parcela up` performs these steps:

1. Find and validate the nearest `parcela.yaml`.
2. Register the checkout on first use and reserve service hostnames. A main checkout gets the project URL. A linked jj workspace or Git worktree gets a preview name.
3. Start the shared proxy if HTTP endpoints are configured and it is not already running. Watcher-only environments skip the proxy and trust setup.
4. Lease backend ports from 20000 through 29999 (the host's `ports.backend` changes the range), including each port a `compose` service's containers publish. The registry checks the optional [environment limit](/docs/cli#config) and records the new session and port leases in one write transaction. Concurrent starts cannot claim the same final slot. When a limit is set, a whole-environment restart holds a private `slot.lock` across the gap between generations. The kernel releases it if the launcher exits.
5. Build the process graph. Start hook dependencies, setup if due, prestart, and the remaining services in dependency order.
6. Wait for hooks to complete, services to start, and explicit readiness checks to pass. For HTTP services, confirm that listeners belong to the graph and readiness paths return 2xx.
7. Publish the environment's HTTP routes, if any. A detached start returns when its owner reports readiness.

The owner holds `owner.lock`, serves its control socket, and saves `owner.json` before any process starts. Each command in the graph runs under `bash -c`, or `sh -c` without bash, in a separate process group. Each process writes its own log. Tasks and `hooks.teardown` run outside the graph with the latest run's variables, or those of no run yet. Task command lists launch the program directly. Task strings and teardown hooks run under `/bin/sh -c`.

A worker without a probe must still be running on the next supervisor check or have completed successfully before the environment reports ready. A dependency is ready after its readiness check passes, after it starts if it has no check, or after it exits 0 if it is a hook. Setup enters the graph only until it has succeeded. Ordinary services do not restart automatically. Sharing publishers can restart up to 10 times after failure.

The setup wrapper writes its exit code to `hooks/setup.exit` inside the environment’s runtime directory. The owner records the exit in `owner.json` and writes `setup-complete` on success. If the owner dies first, recovery checks the recorded exit, falling back to the hook’s exit file. This works even when no processes survive. The next owner clears the old hook files only after recovery. A missing result leaves setup due on the next fresh start, so [seeds must be safe to repeat](/docs/configuration#hooks).

## Idle review

The owner records the generation in a private `activity` file when the environment becomes ready. The local widget script handler and `parcela open` refresh its modification time. The CLI also checks the last completed task and `browse` record. The [idle review](/docs/cli#review-idle-previews) ignores dashboard polling and health checks. When asked to stop a specific preview, Parcela takes the restart and task locks, rechecks eligibility and addresses only the verified generation.

## Shutdown and recovery

`down` asks the owner to withdraw routes and stop the graph. Once nothing that depends on a service is running or stopping, the owner runs the service's `stop` command, if it has one, then sends SIGTERM to its process group. After 10 seconds, remaining groups receive SIGKILL. A `stop` command runs even when its service already exited, because it manages what lives outside the process tree, like containers. Each success is saved in `owner.json`, so an owner that adopts a half-stopped run runs only the commands still owed. The run is stopped only when no recorded process is alive and every `stop` command succeeded. A failed one leaves the run interrupted until `down` runs it again.

For `restart SERVICE`, the CLI sends a generation-bound request over the private owner socket. The owner takes the restart and task locks, checks the original checkout, dependencies and process identities, and grants no new ports or sharing permissions. It waits for the old group and known descendants to exit before starting the same graph node again. The replacement identity is saved immediately. Recovery never replays a pending service restart. The owner can still answer status requests and a concurrent `down` cancels the replacement.

The proxy grants one route lease per generation. An HTTP replacement first withdraws that lease and requires listener ownership, successful probes and renewed publication before acknowledging success. If the replacement fails, siblings can continue running while the environment’s routes stay withdrawn. A worker replacement keeps the lease intact.

Before stopping a generation, `restart` validates its replacement configuration, resolves `env.command` once and checks the backend range. Ports held by this generation count toward available capacity. A detached owner receives the resolved tool environment in a private launch snapshot. It rechecks port ownership at startup. Hooks and service launches can still fail after shutdown.

Sharing belongs to the new generation. Flags and environment variables can override defaults from `parcela config`. Detached owners receive the resolved flags. Use `--no-share` to disable sharing for a run.

If the owner dies, services may survive. The next lifecycle operation acquires the ownership lock and compares recorded PIDs, start times and boot identity with live processes. Parcela adopts matching processes and reuses the saved context for that generation. A missing version manager need not prevent shutdown. Parcela never signals a bare PID from disk. A small check-to-signal PID reuse race remains possible.

Status probes use the recorded generation, owner and process birth identities, lock, socket and pending stop commands to recommend a [recovery action](/docs/cli#status). They leave leases and login restoration intact. A missed reply from a live supervisor does not establish that it has exited.

A different ownership lock inode blocks adoption and automatic cleanup. [Explicit release](/docs/cli#release-a-reservation-after-a-reboot) is limited to a previously ready, unshared run. Parcela locks restart, launch, ownership and tasks, verifies the saved session and requires the owner, children and descendants to belong to one earlier boot. A control socket, missing process evidence or outstanding stop command blocks release. The registry marks the matching generation stopped and frees its port reservations in one transaction. The owner record stays intact.

## Proxy and route leases

On the development machine, a browser opens a name such as `https://shop.localhost:1443`. Caddy terminates TLS and picks a route by hostname and request type. The arrows follow requests to a ready service with the badge enabled. Responses travel back along the same path.

![Caddy routes requests to the dashboard, the badge injector or the app on its leased port.](../diagrams/request.mmd)

The dashboard and injector run inside the proxy process and use private Unix sockets. Ordinary app requests go over HTTP to the service's leased port. The HTTPS listener is reachable by other accounts on the same machine. Separate state directories and ports avoid collisions but do not restrict who can connect.

The background `parcela server run` process supervises one Caddy instance. Every second it renews a lease file per active route; Caddy matches a route only while the file for the current second exists, so routes expire five seconds after the last renewal even if the proxy process dies. Owners ask for an immediate refresh on readiness changes. The server rechecks the current session, ownership lock and backend listeners before acknowledging its own routing token.

Listener ownership is checked with `ps` and `lsof`. An owner checks its own process tree and listeners every 200 ms while starting and every 2 seconds once ready, re-entering the starting phase (and withdrawing its routes) when a listener changes. On each route renewal the proxy checks all leased backend ports in one `lsof` call. This catches a replacement process on the same port.

`ps` and `lsof` can miss their deadline on a loaded machine, so a failed check is retried. After 30 seconds of failures a start fails, but a run that was ready keeps its processes and loses only its routes until the checks work again; its readiness timeout restarts then.

Status requests do not probe a slow app inline. While someone keeps asking, such as the dashboard every 2 seconds, the owner checks each service's health URL every 2 seconds on its own thread, and a reply reuses a healthy answer up to 3 seconds old. The checks stop 10 seconds after the last request, so an idle app's log stays quiet.

If the proxy dies, environment owners attempt to restart it within about two seconds and republish routes. An explicit `server stop` leaves a stopped marker that prevents this recovery. App services keep running while the proxy is stopped.

By default the proxy does not start at login or reboot. The next `up` starts it. By default it listens only on `127.0.0.1:1443`. A busy listener produces an error naming its owner.

## CLI updates and proxy refresh

Foreground `up`, full `restart`, `run` and `ui` reconcile an older running proxy with the current executable. Reading status, URLs or logs leaves the proxy and dashboard sessions alone. Maintenance never starts a deliberately stopped proxy. Background owners, shutdown commands, and explicit diagnostic commands skip this step, so an old owner cannot replace a newer proxy after the CLI on disk is upgraded.

Refresh serializes replacement with other starts and stops. An upgrade from the old owner protocol requires stopping running HTTP environments first. Run `parcela down` in those checkouts, `parcela server refresh` once, then start the selected environments again. This preserves the account CA and project data. Owners on the current protocol can rebind without restarting their apps. Caddy's admin socket has a new name so older owners cannot load their own configuration.

Interactive installed CLIs check GitHub's latest stable release at most once a day. Check results and prompt time live in private `update-check.json`, with a lock preventing concurrent prompts. Accepting a shell-installer update runs the installer and then executes the original arguments with the new binary. The installer invokes a maintenance-only `server refresh` command and respects the selected state directory. JSON, pipes, and internal commands never perform a network update check. Release checks can be disabled independently of local proxy maintenance with `PARCELA_NO_UPDATE=1`.

## Browser inventory

The shared proxy also owns a dashboard at `parcela-dashboard.localhost`, on its existing loopback HTTPS listener. That hostname is reserved when adopting service names. Caddy forwards dashboard requests to a private Unix socket; the dashboard adds no public TCP listener and never exposes Caddy's admin API or owner control sockets.

An inventory worker reads the registry and probes live owners outside the route-renewal loop. Owner probes share a short budget; missed replies appear as unknown. A separate worker serves a cached, allowlisted browser response with a timestamp. It omits saved sessions, owner credentials, commands, and environment variables. Checkout discovery remains read-only. The CLI overview and dashboard share the inventory collector.

The dashboard never frames an app, and Parcela never relaxes an app's CSP. Its page and CSS are built from `lostcoords-ui` while developing Parcela, compiled into the binary, and served only on its own origin, so app pages load none of it; they get only the self-contained badge script. The dashboard's own name and full control of `/_parcela/*` exist only on the loopback HTTPS server. Domain names get a read-only part of that path while `badge` is on, and LAN names a smaller one behind the device gate; with `badge` off the path is the app's own on both, except `/_parcela/certificate` and `/_parcela/ca.crt` on LAN names. Tailscale Serve reaches Caddy through a private Unix socket.

Only an authenticated dashboard session can read or change account preferences at `/api/settings`. A save requires the dashboard origin, an action header and the revision of the settings the user saw. The CLI and dashboard share an edit lock. Changes are limited to the widget, update checks, anonymous usage reporting and the environment limit. Credential files, commands and filesystem paths stay outside this API.

Only the dashboard's own name lists devices and decides about them, at `/_parcela/devices`, with the same-origin and `X-Parcela-Action` rule below. An unapproved request expires 15 minutes after it arrives. Denial removes that request. The waiting page marks each poll so that a proxied check cannot create a replacement request after denial or expiry.

Every loopback app route also sends `/_parcela/*` to the dashboard socket, with Caddy setting `X-Parcela-Environment`, `X-Parcela-Hostname` and `X-Parcela-Access: local`. Caddy always sets them, and the dashboard name deletes them, so a client cannot claim an environment; the dashboard refuses app requests without `local` or `shared` access. That path serves the debug menu script; its own environment's opened URLs, the opened files and the page assets beside them, never dotfiles; the inventory and process logs of registered environments; and start, stop and restart, which the proxy runs as background `parcela --workspace ID` CLI commands. A checkout Parcela discovered but nobody started can only be started: the proxy runs `parcela up --detach` in it, which registers it, and names it until then by the hostname `up` would give it. They ignore the share variables in the proxy's environment, but the host's `sharing` settings apply, as for any `up`. Actions also require a same-origin request with `X-Parcela-Action`, so a cross-site page cannot trigger them. An app page lists, manages, and reads the logs of its own project's environments only, so a script on one project's page cannot stop another project; `/_parcela/` on `parcela-dashboard.localhost`, whose environment headers Caddy deletes, manages every one. `parcela browse` writes those requests to `opens.json` in the runtime directory under a lock, keeping the last 20.

The dashboard shell and static assets can load without credentials. To sign in, `parcela ui` stores a digest in the account's private state and returns a five-minute, single-use link. The ticket is in the URL fragment. The page removes it from browser history and redeems it with a same-origin POST. A new link invalidates the previous unused ticket.

The proxy holds session hashes in memory. Sessions expire after 12 hours or on proxy restart. The browser keeps the token in origin-scoped storage and sends it in the authorization header. This separates dashboard sessions even when accounts use the same hostname on different ports. A signed-in person can issue a separate one-minute ticket for an app host. The resulting session is bound to that origin and environment, with access to the project's controls. Opened file links use a separate key per open and expire with the session.

These checks protect the dashboard and local debug endpoints. Ordinary app and backend requests still reach their services from other accounts on the computer. An approved local app's own scripts have its project permissions.

A registered loopback name keeps its fallback route while the proxy runs. If no active route serves the name, a browser navigation gets a `503` waiting page. Other app requests get a plain `503`. The [waiting page](/docs/worktrees#start-a-worktree-from-a-bookmark) links to the dashboard using only the local hostname. The original path, query and fragment stay in the app tab.

The browser checks the route with `HEAD /_parcela/unavailable`. Caddy answers that probe itself when the route has a live lease. The probe never calls the bookmarked app endpoint. The original tab reloads once the route is ready. Starting an environment requires a separate authenticated action. Shared addresses have no start route.

## Offline pull request capture

The [team viewer](/docs/shared-machines#team-review-workflow) has its own sign-in and queue. The following describes the private dashboard.

The [GitHub inbox](/docs/worktrees#reviewing-an-agents-pull-request) reads one pinned repository on demand. A GitHub App can list pull requests. A separate reviewer token identifies the human whose approval Parcela checks before launch. Publishing a check uses optional GitHub App write access.

The [VM preview](/docs/worktrees#capture-an-offline-pr-preview) starts from a signed-in local dashboard after explicit confirmation. GitHub receives no dashboard credential or preview URL. No guest listener is published on the host.

```mermaid
flowchart TD
  D["Local dashboard · HTTPS 1443"] -->|Inspect and confirm| P["Account proxy"]
  P <-->|Read metadata and objects| H["GitHub API · HTTPS 443"]
  P -->|Optional status event| R["GitHub App reporter · host only"]
  R -->|Checks write · HTTPS 443| H
  P -->|Sealed boot image and verified files| V["Disposable QEMU guest · no NIC"]
  subgraph Guest
    V --> A["Parcela and app · user 1501"]
    V --> B["Chromium · user 1502"]
    B -->|HTTP 127.0.0.1 port 32500| A
  end
  D -->|Session and numbered input| P
  P -->|Five-byte command over virtio| B
  B -->|RGBA over virtio| P
  P -->|960 × 600 pixels| D
```

GitHub authenticates the reviewer and maps the commit to a root tree. Parcela recomputes the Git IDs of each tree and file, then hashes a canonical file bundle with SHA-256. It rejects symlinks, submodules, truncated trees, more than 512 files, files over 2 MiB or source over 16 MiB. A ticket binds that bundle, the base and head, review ID, kernel and initrd digests to one dashboard session. The proxy checks the review again after transfer, before launch and before returning pixels.

The Linux launcher seals the boot inputs in memory and starts QEMU under Bubblewrap with isolated namespaces, a private temporary directory and KVM access. The guest has two virtual CPUs and 4 GiB of RAM. QEMU also needs host memory for boot image copies and overhead. Only one job runs per proxy. The one-shot capture limit is 65 seconds. Interactive sessions have a five-minute limit and stop after 60 seconds idle. A separate process watches QEMU using the Linux boot clock, which counts time spent suspended. A parent-death signal and private PID namespace tear down the guest on proxy failure. A reboot loses the RAM filesystems, jobs and tickets. There is no persistent guest disk to reconnect.

In interactive mode the host passes QEMU one end of a private socket pair. Each numbered input requires the original dashboard session, a same-origin action request and the next sequence number. Only one frame may be outstanding. The guest accepts clicks, scrolling, a limited set of keys and frame or page refresh. Its Chromium control pipe stays inside the VM. GitHub approval is checked before each new frame leaves the proxy. A dismissal between actions is detected at the next check. Previously delivered pixels cannot be recalled.

The guest drops privileges before interpreting project paths. Chromium visits the app on guest loopback and sends fixed-size pixels. The host never decodes guest image formats or serves guest scripts on the dashboard origin. The screenshot can still misrepresent what ran. Always inspect the diff.

## The badge on app pages

Stock Caddy cannot edit response bodies, and a custom build would rule out `proxy.caddy`. So on loopback, domain and LAN app names Caddy sends one kind of request through a small injector in the proxy process, over a second private Unix socket: a `GET` with `Sec-Fetch-Dest: document`, which is a top-level page load. Assets, API calls, WebSockets, frames and clients that send no fetch metadata go straight to the app. On a LAN name the device gate runs first, so only an approved device's page loads reach the injector, which forwards the vouching headers and drops the pairing cookie like the app's own route. Tailscale names have no injector route.

For those requests the injector asks the app for an uncompressed page without conditional or range headers, then adds `<script defer src="/_parcela/widget.js">` before `</head>`, or before `<body` when there is no `</head>`. Comments, quoted attribute values and raw-text elements such as `<script>` do not count as those tags. A page with markup but neither tag gets the script at its end. The script reuses the nonce of the response's CSP header when its script policy has one. A tagged response loses `Content-Length`, `ETag`, `Last-Modified` and other headers that describe the app's bytes, and streams to the browser as it arrives. Anything other than a whole, uncompressed `text/html` page passes through unchanged, as does a page with no place for the tag within its first 1 MiB or 5 seconds.

Caddy names the backend in `X-Parcela-Upstream`, replacing any value from the client. The injector accepts only loopback addresses and removes the header before the app. `badge: false` in the host configuration removes these routes within a second or two, with no restart.

A domain name can be reachable by other people, so its `/_parcela/*` carries `X-Parcela-Access: shared` and is read-only: the script and its icon, a menu page, this environment's state, and the same project's ready environments with URLs under the page's own domain. Rows carry no environment IDs, processes or checkout paths. Actions, logs and opened files, which can hold secrets and sign-in links, answer 403. Caddy replaces the access header, so a client cannot claim `local`. A LAN name's `/_parcela/widget.js`, `/_parcela/badge.png` and `/_parcela/lan` pass the device gate and then carry `X-Parcela-Access: lan`: the script, without the dashboard's address, its icon, and this environment's name and state. Every other request with that access answers 403, and the name's other `/_parcela/` paths are the app's. A sibling appears only when its live owner reports a published URL for the same service and domain.

## Sharing for one run

Sharing is off by default. Each column shows one optional path from another device to the same service. The diagram uses the default LAN and domain ports and omits badge injection.

![LAN clients need device approval. Domains use a front proxy or a dedicated Tailscale Service. Tailscale Serve connects to Caddy through a private Unix socket.](../diagrams/sharing.mmd)

The LAN path requires browser approval. The owner publishes account-qualified mDNS names on the chosen link. Each LAN listener has its own address and routes. Direct LAN uses the account HTTPS port, or the macOS redirect when configured. The optional Linux shared LAN relay uses TLS SNI on 443 to select a private account socket. The account Caddy terminates TLS. Neither arrangement exposes dashboard controls.

Caddy asks the device gate before serving the app or accepting a WebSocket upgrade. The waiting page and public CA download can be reached before pairing. Compare the certificate fingerprint separately. Approval cookies never go to the application. Existing TCP streams can outlive a revocation. Stop the run to close them.

Tailscale sharing chooses free HTTPS ports from `tailscale serve status` and starts one foreground serve process per service. Each Serve process targets a different Unix socket for that run and service. Caddy checks the node hostname and the live route lease before forwarding requests, including WebSocket upgrades. This path has no dashboard or browser pairing. Tailnet policy governs access. Parcela checks the recorded node ID and DNS name before relaunching a Serve publisher. A [dedicated daemon](/docs/shared-machines#use-a-dedicated-tailscale-node) can give an account its own node identity.

With `sharing.pair_domains` enabled, Caddy asks the gate before forwarding a domain request, including a widget request or a WebSocket upgrade. Parcela binds a separate cookie to the host, environment ID and run generation. An approved browser gets read-only widget controls. The app still enforces its own permissions.

A domain uses one of two paths. A [front proxy](/docs/shared-machines#route-a-shared-domain) terminates shared HTTPS and forwards the original hostname over loopback HTTP. A [Tailscale Service](/docs/shared-machines#use-a-tailscale-service) instead forwards encrypted TCP to a loopback TLS listener. The account server verifies the assigned wildcard certificate, key and served leaf. The account Caddy checks the TLS name and HTTP authority and discards untrusted forwarding headers. DNS credentials stay with the operator.

Each domain listener has a separate route table. The server loads local HTTPS first. If Caddy rejects a new listener, the server preserves the working listeners, isolates failures and retries after five seconds. Two runs claiming the same hostname and domain port both lose the route until the collision clears. Owners verify the loaded host and lease before reporting a URL in `shared`. Missing or conflicting routes appear in `live.unavailable_domains` and `parcela doctor`.

Publishers belong to the process graph and stop with the run. Foreground Tailscale serve entries disappear when their owning process exits, including after SIGKILL. Parcela never uses Funnel.

For [shared bookmarks](/docs/shared-machines#reopen-a-stopped-shared-bookmark), the domain router strips the reserved `X-Parcela-Route` response header from upstream apps and marks its own unmatched 404 responses. An optional Caddy front proxy snippet can show static instructions on a marked miss or a failed upstream connection. The page sends no request to a dashboard. A separate OS login authorizes access to the CLI. Its confirmation code exists only for one prompt. The CLI compares the reviewed checkout, launch configuration, account settings and previous session with a fresh inspection, then pins that session through the launch and ownership locks.

## Durable state and sockets

If a supervisor dies during a registry write, the next registry access can finish SQLite’s rollback, even for `parcela status`. Leave the journal beside the database. This restores a consistent registry. Check [recovery instructions](/docs/cli#status) separately for surviving processes or stale reservations.

The state directory follows this precedence:

1. `--state-dir`.
2. `PARCELA_STATE_DIR`.
3. `$XDG_STATE_HOME/parcela`.
4. `~/.local/state/parcela`.

The directory has mode 700. It contains the following records:

| Path under state | Contents |
| --- | --- |
| `registry.sqlite3` | Projects, registrations, names, and port leases. |
| `proxy/` | Caddy configuration, frontdoor configuration, logs, certificates, and the CA. |
| `environments/<uuid>/` | Context and owner records, hook markers, logs, data, temporary files, and cache. |

Control and Caddy admin sockets use a hash of the state path under a per-user temporary directory. The base is `parcela` inside macOS's per-user temporary directory or `/tmp/parcela-<uid>` on Linux. Socket placement does not depend on environment variables. This keeps processes in agreement and paths within Unix socket length limits.

`rm` removes registration, not source, and runtime files only with `--data`, after the registration is gone. `rm --orphans` finds runtime directories no registration owns; it lists them before the registry is read, since `up` registers an ID before creating its directory, and refuses without a readable registry. A configured teardown hook can change external data. Read-only inspection does not register a checkout or start processes.

## Source map

The crate is grouped by subsystem. The groups organize the code; they are not strict layers, since an environment publishes routes and the proxy reads environment status.

| Group | Module | Responsibility |
| --- | --- | --- |
| `src` | `process`, `http`, `paint` | Process identity, groups, signals and listener ownership; a small HTTP client for readiness and Caddy's admin socket; terminal color. |
| `project` | `config` | Parses format version 1 and validates manifests. |
| | `compose` | Runs a `compose` service: reads the ports its containers publish from `docker compose config` on `up`, writes the environment's Compose override, and forwards a `compose.http` service's `$PORT` to its container, so routing still reaches only listeners the graph holds. |
| | `startup` | Chooses the identity a checkout registers with: the project name or a preview name. |
| | `discovery` | Reads jj and Git checkout inventory without modifying it. Unresolvable jj roots are reported and omitted without hiding live checkouts. |
| | `checkout` | Creates explicit Git worktrees or jj workspaces without starting services or copying data. |
| | `snapshots` | Saves declared environment data with SQLite backups and checksums; restores only to absent data directories. |
| `state` | `registry`, `ports` | Stores identity and reservations, leases backend ports. |
| | `host` | Reads and writes the machine's own settings, `parcela config`. |
| | `private`, `sockets` | Owns private files, locks, and socket placement. |
| | `context` | Reports an environment's resolved context for `parcela context`. |
| `environment` | `launch` | Validates `up` and `run`, leases ports, records the session and starts an owner. |
| | `variables` | Builds the variables every process, hook and task sees, and prepares the runtime directory. |
| | `owner`, `record`, `health`, `echo` | The owner loop: readiness, route publication, control requests and shutdown; `owner.json`; cached health checks; process output on the terminal or `owner.log`. |
| | `supervisor`, `logs` | Runs the process graph and retains process output. |
| | `control`, `lifecycle` | The owner's control socket, and the client side of `down`, `restart`, `status`, `logs` and detached starts. |
| | `recovery` | Adopts a run whose owner died, or marks it stopped once nothing of it is left. |
| | `tasks` | Runs `parcela task` and `hooks.teardown`. |
| | `inventory` | Collects read-only status of every environment for the CLI overview and the dashboard. |
| | `autostart` | Installs the per-user login service and finds environments a reboot interrupted. |
| `proxy` | `mod` | Starts, stops, refreshes and revives the proxy, and installs or removes CA trust. |
| | `daemon` | `parcela server run`: owns Caddy, the dashboard and the injector, and renews route leases. |
| | `router` | Builds Caddy configuration and route leases, and loads them over the admin socket. |
| | `frontdoor`, `relay` | The proxy's HTTPS port, the optional 443/80 relay, and the LAN redirect. |
| | `devices` | Checks browser approvals for LAN and paired domain routes. |
| | `dashboard`, `inject`, `opens` | Serves the local browser dashboard, switcher and app debug menu; adds the badge script to HTML page loads on loopback, domain and LAN names; records what processes hand to `BROWSER`. |
| `share` | | Plans LAN, Tailscale and domain sharing and allowed host variables. |
| `cli` | | Parses arguments, selects commands, and renders output. |

## Privileged changes

CA trust changes occur only through `parcela trust` or a first terminal `up`, behind the system password prompt. Nonterminal runs never change trust.

`parcela autostart enable` installs a per-user service (a LaunchAgent, or a systemd user unit) that runs `parcela autostart run` once at login. It runs `up --detach` for each environment whose last session was running but whose owner is gone, which is what a reboot leaves; `down` marks a session stopped, so stopped environments stay stopped. It needs no root.

`parcela relay install` is the only system-service installation path. For the local relay, the service manager owns loopback port 443 (and 80 when free) and relays connections as the user: launchd with `nc` on macOS, systemd socket units with `systemd-socket-proxyd` on Linux. The optional shared LAN dispatcher runs as an unprivileged user under systemd.

`parcela relay install --lan` adds a packet-filter redirect, also behind the password prompt. On one interface, connections to its address on 443, and on 80 when nothing answers there, go to the proxy's port on the same address, which only the LAN listener holds. Loopback is never a target, so unshared environments stay off the LAN. It is macOS only. Root's launchd loads pf rules into the `com.apple/parcela` anchor at boot with `pfctl -E`; the stock `/etc/pf.conf` evaluates that anchor and is not edited. The rules are plain `rdr`, without `pass`, so filter rules still see the redirected connections. pf does not redirect this Mac's own connections to its LAN address, so on the machine itself the port-less `.local` URL does not connect; `<name>.localhost` serves it there. The install checks the rules with `pfctl -n` before the password prompt and removes the rules file and daemon if a later step fails, since a rules file left behind makes `.local` URLs drop the port. A program that starts listening on that address's 443 after the install is hidden by the redirect.

For contributor commands and live verification, see [Contribute to Parcela](/docs/contributing). For site checks, see [Build the documentation site](/docs/docs-site).
