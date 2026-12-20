# Parcela architecture refactor and simplification

**Product requirements · 19 December 2026 · approved design for a breaking release after v0.14.0**

[Decision](#decision) · [Developer experience](#developer-experience) · [Architecture](#architecture) · [Sharing](#sharing-and-identity) · [URL tradeoffs and other proxies](native-ingress-urls.md#url-and-listener-decisions) · [Reviews](#review-and-agent-workflows) · [Clean installation](#clean-installation) · [Release gates](#delivery-and-release-gates) · [Boundary review](native-ingress-contract.md#boundary-review) · [Engineering contract](native-ingress-contract.md) · [Vostro PARC-97](https://vostro.lostcoords.com/i/lostcoords/PARC-97)

## Decision

Ship **one Parcela executable per platform, one administrator-provisioned installation per machine, one native Rust HTTPS service and one registration per participating OS account**. Use the same setup on a laptop and on Tower. Developers run normal commands without elevation. A machine with one developer has one enrolled account. A second account adds a namespace and a private execution agent, with no additional HTTPS server.

Replace Caddy for Parcela traffic. Use maintained HTTP, TLS and certificate libraries. Implement the small set of proxy policies that Parcela owns. Remove the separate Caddy download, admin socket, config renderer, per-user HTTPS servers, local relay and domain bridge from the final product. An unrelated operator proxy can continue serving its own sites.

**What changes for the user.** An administrator installs Parcela once. The developer runs `parcela up` in a checkout and receives a local URL. The same command on a second checkout gives it a distinct origin and leaves the first browser session connected. Publishing is a separate choice. Ordinary users never configure the proxy.

**One way to share a trusted workspace.** Every trusted workspace starts local. Select the running app and share it with a LAN or tailnet audience. Tailnet access uses one embedded Parcela device per installation. All accounts, worktrees and review links use that same device. No Tailscale software, login, domain or internet access is required for local development.

The [v0.14 architecture](../docs/app/views/pages/architecture.html.md) and [sharing specification](sharing.md) document the current system. No installation, trust, route or credential changes follow from accepting this document. Commands below describe the target CLI.

### What the independent review changed

**Start with local development.** Prove native routing, browser isolation, recovery and local machine enrollment first. Keep remote sharing and review execution disabled in the new build until each has passed its own tests. Keep the released product on its maintained backend during this work. There is no runtime backend selector.

- The owner CLI and one trusted dashboard per account handle privileged actions. An optional widget only shows context and links to the dashboard. The app never receives a control credential.
- A workspace owns stable origins and data. Its services can restart independently. A browser grant can end while the app stays up. A browser can retain data after the grant ends.
- One review service coordinates disposable PR guests. The reviewer opens the app directly in a browser after an explicit decision to trust the frontend. Branch commands run inside the VM.
- No Parcela account, password service or hosted control plane. OS enrollment identifies developers. Pairing admits browsers to shared applications. GitHub identifies reviewers. These decisions are independent.

See the [boundary review and release tests](native-ingress-contract.md#boundary-review) for the evidence behind these choices and remaining gaps.

### Why change now

A developer reviewing a second worktree should never break the first one's live reload. The published v0.14 Linux build with Caddy 2.11.9 closed an unrelated WebSocket on each of three starts and three stops. Plain HTTPS requests continued to return 200. [Caddy documents this behavior on reload](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy#streaming). HTTP health checks alone missed the failure.

A static Caddy configuration with a dynamic upstream also preserved the connection. That remains a useful comparison. Shipping a native implementation removes an installer, a configuration language, an extra process and a coordination protocol. It gives Parcela direct control of **which** streams to close on revocation. It also makes us responsible for HTTP intermediary correctness, CA operation and updates of linked libraries. The [experiment and parity gates](native-ingress-contract.md#evidence-and-alternatives) decide whether we can ship.

### Product outcomes

| Person | Outcome | Observable success |
| --- | --- | --- |
| Developer | Start an existing stack without knowing ports, certificates or proxy software | After machine enrollment and optional trust, `parcela up` prints usable local URLs. No separate proxy setup or project adapter. |
| Developer with several agents | Keep multiple independent tasks alive | A second checkout can start, stop, restart or crash without interrupting the first. Data policy is visible before launch. |
| Developer on a Mac using headless Tower | Manage Tower with a browser bookmark | Approve the Mac once from a Tower terminal. Reopen over the tailnet when no apps or interactive sessions are running. |
| Machine operator | Set access policy in one place | One installer, service status, enrollment list and network policy. Operators can disable an audience without editing checkouts. |
| Teammate | Open exactly the intended app | A browser sees the app or a clear admission state. A shared link conveys no dashboard or shell authority. |
| Reviewer | Inspect a specific change without starting branch code on the host | GitHub sign-in, exact-revision approval and explicit launch lead to a private app URL backed by a disposable VM. |
| Maintainer | Diagnose a broken URL from one report | Identify its owner, current run, route state, failed check and next action without exposing secrets. |

**Scope.** The replacement covers local development and the dashboard on supported Linux and macOS hosts. Sharing and the review service are separately gated. VM execution requires Linux x86-64 and KVM. Defer project VMs, cold handoff, hosted accounts, a cloud control plane, automatic PR execution, public tunnels, arbitrary proxy configuration, HTTP/3, a second rootless setup and memory snapshots. A developer without administrator approval cannot install this release. Record that tradeoff in onboarding.

## Developer experience

### Install once

An operator acquires the verified platform artifact through the package manager or release archive. The supported machine setup is the same in either case. Verify the release before staging it under an absolute administrator-owned path with protected ancestors. The example assumes that path already exists. Never elevate an executable directly from a user-writable Homebrew, mise or checkout directory. Illustrative Linux or macOS commands for Alice follow.

```sh
sudo /opt/parcela/staging/parcela install --account alice
parcela doctor
parcela trust
```

1. Preflight platform, executable ownership, previous installations, ports and state. Print affected accounts, services, filesystem locations, network audiences and any conflicts before changing the machine. Support `install --plan` without writes.
2. Provision the root-owned executable and service definitions. Start the machine HTTPS service under a dedicated low-privilege identity and provision a separate local issuer. Register Alice explicitly. Project commands never inherit installation privileges. Installs are idempotent. A second invocation cannot replace another user's registration.
3. Reserve one local HTTPS port on exact loopback addresses. Default to 1443. The operator may explicitly choose 443 for portless HTTPS. Preflight both address families, wildcard listeners and socket activation. Leave port 80 and existing proxies untouched. Refuse a collision and explain the alternatives. A chosen 443 can block a future wildcard proxy even with no apps running. See [listener options and the current Tower and Mac routes](native-ingress-urls.md#listener-options).
4. Explain trust and display the CA fingerprint. Only `parcela trust` on a terminal with explicit OS approval installs trust. Declining leaves HTTPS available for clients using the exported CA. Automation receives instructions, never an interactive trust attempt.
5. `parcela doctor` verifies compatibility, account registration, service reachability, listener, certificate and trust status. It separates required failures from optional integrations.

On Tower the installer is invoked by the managed infrastructure configuration using the same artifact and plan. Ansible and mise are operator tools. Neither belongs in the developer onboarding requirements. Keep one authoritative version and reject a second writable copy shadowing the system executable.

### Run and return to a project

```sh
parcela init
parcela up
parcela create signup
parcela status
parcela ui
```

- **Setup.** Use `init` to review an existing project offline or preview a new configuration. Use `init --inputs` to register without starting. Review project commands, setup hooks, named ports, credentials and data policy. Offer a copyable setup prompt in the same flow so an agent can adapt an unfamiliar stack. Keep app-specific commands in `parcela.yaml`.
- **Launch.** The account agent validates the selected worktree, reserves names and ports, starts its supervisor and waits for service readiness. Publish only verified endpoints. An HTTP environment becomes locally usable after the edge acknowledges the route. If the owner stops while the edge is unavailable, block upstream access immediately and finish cleanup without waiting indefinitely for an acknowledgment. Worker-only runs require no certificate or route. A failed optional share leaves a working local app available with a visible warning.
- **Work in parallel.** The owner can register verified Git or jj siblings and create a detached Git worktree from the local or paired dashboard. Use the terminal for jj creation because the VCS can snapshot current edits. `create signup` makes a sibling checkout and prints its path. Run `up` there to start it. Git worktrees and jj workspaces each retain their own workspace ID, stable names, process graph, logs and data directory. Branch renames preserve URLs. Two workspaces can display `signup`. Disambiguate them by checkout path when selecting one. Allocate a different hostname for each. Reject a conflicting checkout path before writing files.
- **Data.** Offer one PostgreSQL server with separate databases and roles for trusted worktrees as a documented recipe. Separate queues, caches, storage paths and callbacks explicitly. Projects can choose Compose per workspace. The dashboard can save and restore declared data. No automatic external database cloning, schema rewriting or production credentials.
- **Return.** A stopped local bookmark can link to the reserved dashboard. Show the owner the current checkout, commands, setup hooks and data policy there. Require a fresh confirmation if any changed. Keep the original tab's path, query and fragment in that tab. With no account agent, show a generic 503 and the local `parcela ui` command. No GET, preview, health check or shared visitor starts code.
- **Stop.** `down` withdraws routes and stops processes while preserving edits and data. The dashboard previews cleanup, hooks and Git state. Workspace discard, runtime deletion and teardown require separate explicit user actions. In the candidate, the owner manages source and file deletion outside Parcela. The dashboard offers a [final teardown hook](native-worktrees.md#run-an-optional-final-hook) and a separate retirement of the registration and its names.

### Keep the command surface small

| Intent | Target CLI | Behavior |
| --- | --- | --- |
| Prepare a project | `init` | Review declarations offline or preview a new file. Register without starting with `--inputs`. Never execute hooks here. |
| Work on another task | `create NAME` | Create a worktree or jj workspace. Use Git or jj directly for custom branch and revision choices. |
| Run the current checkout | `up`, `down` | `up` waits for readiness, prints local URLs and returns. Repeating it reports the same run. `down` ends shares before stopping processes. |
| Inspect it | `status`, `logs` | Bare `parcela` shows status and the next action. `status --json` includes URLs, readiness, service failures and share expiry for automation. |
| Grant or end access | `share lan`, `share tailnet`, `unshare` | Select one running HTTP endpoint. Prompt only if ambiguous, require a service name when noninteractive. Show the exact URL, audience and end time. |
| Manage the workspace | `ui` | Browser approvals, service restart, settings, logs, snapshots, cleanup and PR review. No parallel fleet of administrative commands. |
| Fix setup | `doctor`, `trust` | Diagnose without mutating. Install trust only after an explicit OS prompt. |

The entire routine loop is `up`, `status`, `logs` and `down`. Resolve the workspace from the checkout. Keep `-C` for automation and `-w ID` when the checkout is gone. Support `status --wait` on an observed run and `--if-run ID` on `down` and `unshare` so a delayed cleanup cannot stop a successor. Drop background switches, launch-time sharing flags, network environment overrides, saved share defaults, arbitrary listener selection and proxy management. `up` always starts locally. Running `up` on an already shared workspace reports that grant, without extending it. `unshare` ends it. Keep project commands in the project's own tooling.

Administrators use `install` to provision or reconcile machine policy and `uninstall` to remove it. `install --plan` previews the exact changes. Enroll or disable another account, connect the installation to its tailnet and choose the naming policy in this same setup flow. A protected policy file supports repeatable infrastructure provisioning. Ordinary developers never need to choose a provider, run a daemon command or edit that file.

## Architecture

One distributable can run several processes with different privileges. The machine service owns listeners, TLS termination, namespace reservations, route leases, network policy and admission limits. The account agent owns private state, verified app connections, dashboard actions and process supervision. The machine service has no general-purpose command execution API.

```mermaid
flowchart TB
  Local["Local browser"] -->|"Loopback 1443 or assigned 443"| Edge["Parcela edge · TLS and listener policy"]
  Phone["LAN browser"] -->|"LAN IP 1443 or 443"| Edge
  Peer["Teammate"] -->|"HTTPS to app hostname"| Node["One embedded Parcela device · TCP 443"]
  Mac["Owner on Mac"] -->|"Private dashboard hostname"| Node
  Reviewer["Reviewer"] -->|"Review and app HTTPS origins"| Node
  Node -->|"Verified stream and peer identity"| Edge
  Issuer["Local issuer"] -->|"Local leaves"| Edge
  Edge -->|"Registered app or authenticated dashboard"| Check["Authority, audience and lease"]
  Check -->|"Private channel"| Agent["davafons agent"]
  Check -->|"Private channel"| Other["xyaman agent"]
  Edge <-->|"Control requests and admitted app streams"| Review["Review service"]
  Agent -->|"Verified backend"| A["davafons app"]
  Other -->|"Verified backend"| B["xyaman app"]
  Review <-->|"Start, relay private streams and destroy"| VM["Disposable PR guest"]
  Review -->|"HTTPS 443"| GitHub["GitHub"]
```

The machine service terminates TLS. It accepts local dashboard names on loopback and one optional remote dashboard at the private device's exact FQDN. Keep the two sessions separate. A single embedded device accepts private TCP 443 independently of the host's own listeners. Custom DNS points to the device IP. A Tailscale Service has its own virtual IP on the same embedded device. The edge validates the listener, exact hostname, owner and access grant before handing a request to the appropriate account. Only the selected app is reachable through a private edge-to-guest channel. The guest has no host port mapping, independent public route or network adapter. See the [listener matrix](native-ingress-contract.md#listeners-and-authorities).

**How a checkout goes live**

```mermaid
sequenceDiagram
    participant CLI as CLI or dashboard
    participant Agent as Account agent
    participant Owner as Workspace supervisor
    participant App as App
    participant Edge as Machine edge
    CLI->>Agent: Start selected workspace
    Agent->>Edge: Reserve exact names and machine ports before hooks
    Agent->>Owner: Begin a new run generation
    Owner->>App: Start services on leased ports
    Owner-->>Agent: Report readiness and listener identity
    Agent->>Edge: Publish verified local endpoint only
    Edge-->>Agent: Return route lease or per-route failure
    Agent-->>CLI: Return local URLs and run ID
    loop While the run is healthy
        Agent->>Edge: Renew the active generation
    end
    CLI->>Agent: Stop workspace
    Agent->>Edge: Withdraw this generation
    Edge-->>Agent: Confirm admission and streams closed
    Agent->>Owner: Stop services and keep workspace data
```

### Configuration hierarchy

| Scope | Owns | Never supplies |
| --- | --- | --- |
| Machine · operator-owned `/etc/parcela/machine.yaml` on Linux or `/Library/Application Support/Parcela/machine.yaml` on macOS | Enrollments, immutable account aliases, listener addresses, allowed suffixes, SNI rules, external certificate references, quotas and permitted audiences | Shell commands, developer secrets or worktree paths |
| Account · `~/.config/parcela/config.yaml` | Run limit within quota and default data location | Other accounts' bindings or trust policy |
| Private checkout inputs · `environment.json` | Owner-supplied variable overrides for one workspace | Service definitions, reserved variables, public origins or sharing |
| Project · `parcela.yaml` | Services, dependencies, hooks, runtime variables, exact HTTP endpoints, health checks and declared data | Sharing grants, arbitrary proxy targets, CA policy or review authority |
| Run | Explicit selection, generation, desired audience and deadline | Permission beyond operator policy |

The candidate keeps the account file optional. It accepts version 1 with `max_runs` and `data_location` only. The agent checks the owner file on each new launch and saves the data choice with the first registration. The dashboard saves appearance preferences separately. See [account limits and storage](native-installation.md#set-personal-limits-and-storage).

Use the [native schemas and examples](schema/README.md) for each input and the JSON status contract. The installer generates the machine file from explicit options or an administrator’s policy request. A laptop user never needs to edit it. Account and project settings never enter a privileged parser as executable instructions. Keep one-off tasks in the project's own tools. Native `init` rejects the released CLI’s `tasks` and sharing sections during offline review.

## Sharing and identity

**Decision on readability.** Keep `shop` and `signup-shop` as the human names. Append a stable 10-character random suffix to trusted app hosts and a 16-character suffix to disposable preview hosts. The [origin reuse experiment](native-ingress-urls.md#the-name-decision) reproduced stale UI on the same hostname after restart. No short alias or bare-name redirects. Provide Open and Copy URL directly in CLI results and the dashboard.

| Example | Who sets it up | Admission |
| --- | --- | --- |
| `https://shop-k4h7nv2q5z.localhost:1443` | Parcela allocates a readable name and permanent random suffix for this reservation | Local machine. Other local users may reach native app ports. |
| `https://shop-p3v6wc4m7h.localhost:1443` | Second account or another checkout has a separate reservation | Distinct browser origin. |
| `https://shop-k4h7nv2q5z.local:1443` | Operator permits a private interface and the owner chooses `share lan` | Browser approval and independent trust in the local CA. |
| `https://parcela-b3k7y6rw2tx4p5vd.tail1234.ts.net/` | Optional private dashboard at the device's own name | Enrolled owner and approved browser on the paired device. No app sharing required. |
| `https://app-k4h7nv2q5z.tail1234.ts.net` | Without a domain, the operator defines a Service for this app | Same browser approval. Only the opaque Service name goes into public certificate logs alongside the tailnet DNS name. |
| `https://shop-k4h7nv2q5z.dev-a.example` | With a wildcard, the owner chooses `share tailnet` | Private device, network grant and browser approval for the endpoint and run. |
| `https://shop-p3v6wc4m7h.dev-b.example` | Same device, separate user and cookie boundary | The second owner approves browsers independently. |
| `https://review.example.org/acme/shop/pull/42` | Operator reserves a trusted control site outside the app and preview domains | GitHub sign-in, policy and approval. No app code here. |
| `https://shop-pr42-b7mt4dw6nq3p2x5k.preview.example/` | Broker allocates a fresh name for the approved launch | Private network, dedicated run and admitted browser. No general-purpose sharing. |

A worktree's reservation survives stops, service restarts and branch renames. Deletion, replacement by a different checkout or clean installation assigns a new origin. Previews get a new origin on every launch, including relaunch of the same commit. Names have no authority. The dashboard has its own reserved, installation-bound origin. The review control site's exact DNS name and GitHub callback are operator-managed and never allocated to projects.

### One device for the installation

Connect one embedded Parcela device per installation, even with two OS accounts. This follows the [Rex model](https://www.superlogical.com/rex/docs/linux/remote-access). Tower's SSH, staging services and existing Tailscale identity stay independent. The host may have no Tailscale client. Never enable Funnel or change host Serve rules.

### Headless Tower from a Mac

**Give Tower one private dashboard bookmark.** When enabling remote management at installation, reserve the embedded device's own HTTPS name exclusively for the dashboard. This works under either app naming policy, even with zero shared apps, no custom DNS and no Tailscale Service definitions. Local installations stay local by default. Require MagicDNS, Tailscale HTTPS, explicit owner enrollment and network policy permitting the owner's device. Show the actual URL after verification.

1. **Approve one browser.** Run `ssh -t tower parcela ui --pair` from the Mac as the enrolled user. Open the printed HTTPS address in the Brave profile you use. Choose **Pair this browser**. Check the hostname, device, user and Tower account. Type the matching code in SSH, then close the terminal. Approve only a profile you trust. Anyone using that unlocked profile can operate the dashboard.
2. **Everyday use.** Open the bookmark in the same profile. The browser proves its approval without a prompt. Start or stop a registered workspace, inspect logs and approve individual visitors where sharing is enabled. The Mac only needs Brave and Tailscale. Its own Parcela installation can run at the same time.
3. **After reboot.** Start the dashboard and selected user service before interactive login. Restore approvals. Require fresh browser proof for a new session. Leave projects stopped and shares withdrawn. Show an unavailable user service or locked home directory explicitly.
4. **Lost browser or device.** Revoke the previous approval from another signed-in owner dashboard or `parcela ui --revoke NODE` on Tower. Replacing the Mac, changing its Tailscale identity, using another profile or clearing site data requires a new approval.

```mermaid
sequenceDiagram
    participant M as Brave on Mac
    participant D as Tower dashboard
    participant T as Owner terminal
    participant A as User service
    T->>D: Open five minute pairing window
    M->>D: Open device HTTPS name
    D->>D: Verify private peer
    M->>D: Prove the browser holds its profile key
    D-->>M: Display comparison code
    D-->>T: Show code, identity and device
    T->>D: Approve exact binding once
    D-->>T: Terminal may disconnect
    M->>D: Prove the same key for a fresh session
    D->>A: Request enrolled account state
    A-->>D: Workspaces and status
    D-->>M: Tower dashboard
```

Remote management is a separate permission from visiting an app. A teammate can use a shared app without any dashboard rights. A paired Mac gets no implicit access to a shared app or PR. Never route dashboard traffic through an app hostname, LAN, PR URL or the Mac's local relay. See the [remote access contract](native-ingress-contract.md#remote-dashboard).

### Tailnet names with or without a domain

The developer always runs `parcela share tailnet`. Choose one naming policy at installation. Both options preserve HTTPS on 443 and the app at `/`. Both require a permitted peer, explicit sharing and browser approval. Neither opens a LAN port.

| Operator setup | What happens on the first share | Later runs |
| --- | --- | --- |
| No domain · Tailscale Services | Parcela prints an opaque Service name. The tailnet admin defines that Service for TCP 443, allows the tagged Parcela device as the sole host, approves it and grants the intended audience. Verify MagicDNS and HTTPS before opening access. | Reuse the definition for that endpoint only. Advertise it again only on explicit share. |
| Your domain · wildcard DNS | Point a wildcard at the embedded device and supply a matching certificate once per permitted zone. Verify the exact name and chain. | New worktrees share without a new DNS record, certificate, node or network policy edit. |

**Choose Services for occasional trusted app sharing.** A Service is a named endpoint on the existing device. There is no registration for a local worktree, an internal database or every `up`. A developer who wants to expose two different web endpoints needs two definitions. Without admin help a regular tailnet member may be unable to complete setup. Show the exact missing step and keep the app local.

**Choose wildcard DNS for Tower, frequent worktrees and PR previews.** Separate trust groups, production logins, review controls and preview apps by registrable domain. Tower's current subdomains of `lostcoords.com` share parent cookies. Review them before any cutover. Direct PR apps require a dedicated preview wildcard and a separate trusted control site. Without these, keep the GitHub inbox available and launch disabled. See [naming limits and alternatives](native-ingress-urls.md#tailnet-naming).

**Share after launch.** At `up`, reserve the exact eligible origins and pass them to the developer process for host, redirect and CSRF configuration. Reservation publishes nothing. At `share`, validate the selected audience and endpoint against the running configuration. If it lacks that origin, report `restart_required` and ask for an explicit local restart. Never widen a host allowlist, change an existing PID, expose a sibling API or switch audiences silently. Report a verified route and a working application separately.

### Consent rules for trusted workspaces

These rules cover developer apps. [GitHub previews](#github-previews) have separate authorization. Pairing a device with a developer app grants no access to a preview.

1. No project, environment variable or saved preference can publish an app. Sharing requires an explicit action on a healthy run. A new run always starts local.
2. A grant records workspace, service, run generation, audience, hostname and deadline. Permit one external audience per endpoint. Require withdrawal before switching audiences. A service restart can retain the grant within the same run and deadline. A reboot, stop, policy change removing access or loss of identity ends it.
3. `unshare` closes the endpoint to remote visitors, cancels live streams and leaves the local app running. It also clears pending requests and approvals for that grant. Stopping an app leaves the installation's device enrolled.
4. **Browser access** shows code, hostname, project, scope and expiration. Owners can approve, deny or revoke from their local or paired remote dashboard. Compare the code and verify the scope before any decision. Require browser approval for LAN and tailnet apps even when network policy permits the peer. Pairing and CA trust are independent.
5. Keep local sign-in on the account-specific loopback origin. Remote sign-in is available only through the dedicated [headless dashboard](#headless-tower-from-a-mac). Never embed control links in shared apps or GitHub checks.

### Dashboard and widget

Open **Projects** to see the owner's projects and registered checkouts.
Selecting a project shows all its worktrees, services, local URLs and
explicit LAN or Tailscale grants together. Keep inactive reservations
under their checkout without a link. Search by name, service, address,
port, path, workspace or run ID. Reveal the matching service even when
another one is the default. Put visitor approvals and revocation in
**Browser access**. Show **Pull requests** only for a configured, read-only
inbox. Keep **Issues** and **Settings** accessible across projects.

Show the exact URL and publication state beside the service. Use
**Connection details** for ownership, transport, authentication,
readiness, expiry and the next action. Distinguish app readiness from
host publication. On a paired browser mark local URLs **Host only**.
Link only to current, explicitly shared apps the browser can reach
privately. Never infer second-device verification from publication.

**Settings** shows read-only machine policy and editable personal preferences. The dashboard never prompts for root. A compact health panel shows service and agent versions, trust fingerprint, certificate expiry, last successful lease renewal and quota usage. **Issues** offers safe actions based on evidence such as resume, inspect logs or complete an interrupted stop. Unknown ownership never becomes a one-click destructive action.

Forward app HTML unchanged in the first native milestone. Add the read-only widget separately once injection, CSP and streaming tests pass. Local views can show service status and an ordinary link to the reserved dashboard, with no ticket, return URL or bearer in the link. Exclude logs, start, stop, approval and environment contents. Shared visitors get no dashboard link. Suppress the widget for review, third-party frames and authenticated control pages. Keep app CSP and unsupported response bodies intact.

## Review and agent workflows

| Lifetime | Durable identity | Stop, expiry or handoff |
| --- | --- | --- |
| Workspace | Account enrollment, repository, worktree, name, edits and declared data | Remains registered until explicit removal. Record the current branch, diff and test evidence. |
| Run | Unique generation, supervisor or guest, service graph, limits and backend identities | Withdraw routes, stop jobs and release compute. Keep workspace state. |
| Endpoint publication | Workspace run, service, listener and monotonically increasing publication revision | A service replacement withdraws only its own streams. Reattach after fresh verification with a higher revision. |
| Share | Endpoint, generation, audience, approved browser if applicable, deadline | Cancel new and existing access for that grant. A new run requires an explicit share. |
| Agent session | Workspace, writer generation and permitted operations | Stop owned jobs and invalidate tools before handing off the writer. |
| Review | Repository ID, PR, head and base, reviewer, browser grant, launch ID, guest and expiry | Close the route and streams, revoke credentials, destroy writable state and retain only the audit record. Already delivered code may keep running. |

### Trusted changes

A human or authorized agent creates an independently editable checkout, starts a run and can leave its URL and diagnostics for review. The supervisor owns the processes after the CLI exits. Reopening a stopped workspace uses current commands and data policy. A workspace can outlive several runs and branches. Losing a lease never deletes files.

Keep trusted development native in this release. A worktree has one supervisor and can run several services. Worktrees under the same OS account share that account's authority. For an agent handoff, leave the checkout, run, URL and diagnostics for the next person. No moving live processes between machines, guest snapshots or shared development VMs. [Current guest measurements](../examples/pr-review/capacity.md) cover tiny apps only.

### GitHub previews

**Open the app in the reviewer's browser.** The inbox and any enabled PR check link to a trusted review page such as `https://review.example.org/acme/shop/pull/42`. It shows the repository, exact commit, base, requested resources, expiration and risks. The authenticated reviewer chooses **Launch and open**. The click opens a trusted progress tab immediately. When the VM is ready that tab navigates to `https://shop-pr42-b7mt4dw6nq3p2x5k.preview.example/`. The reviewer gets normal navigation, browser developer tools, forms, static assets and WebSockets. No shell, desktop, screen stream or VM management is exposed.

**The VM contains branch processes.** JavaScript returned by the app runs in Brave on the reviewer's computer. It can make requests from that device or transmit information the guest supplies. Only admit revisions a maintainer has reviewed for browser use. If that decision cannot be made, leave the PR as source and metadata only. Never run a PR automatically. A GitHub comment, check, link, bot or agent request is not a launch decision.

```mermaid
sequenceDiagram
    participant R as Reviewer in Brave
    participant B as Private edge
    participant C as Review service
    participant G as GitHub
    participant A as Guest app
    R->>B: Open trusted review site
    B->>C: Relay review request for verified peer
    C->>G: Check identity, policy and exact approval
    C-->>B: Revision and browser risk
    B-->>R: Display confirmation
    R->>B: Confirm Launch and open
    B->>C: Submit one-use operation
    C->>G: Revalidate approval
    C->>C: Reserve machine slot
    C->>B: Verify fresh host, private DNS and certificate
    C->>G: Fetch pinned source and recheck approval
    C->>A: Start fresh VM with verified files
    A-->>C: App ready on guest loopback
    C->>G: Verify again before publication
    C->>B: Bind run and allow handoff
    B-->>R: One-use browser handoff
    R->>B: HTTPS at preview origin
    B->>C: Open authorized run stream
    C->>A: Forward over private channel
    A-->>C: App response
    C-->>B: Response stream
    B-->>R: HTTPS response
    C->>B: Stop, expiry or revoked approval
    B-->>C: Confirm withdrawal and drain
    C->>A: Destroy and verify VM exit
```

**One deployment, separate runs.** A shared review service owns the machine budget and trusted image. Give each confirmed launch its own disposable VM, writable disk, app origin and browser grant. The repository identifies the policy. The PR identifies the discussion. Neither is an isolation boundary. A commit change ends the old run. Reloading or opening another tab in the authorized browser keeps the same run. A second person can request an independently authorized launch under their own identity. Sharing one live app would also share mutable test data and actions, so omit shared sessions and observers in the first release.

| Unit | Reuse decision | Rationale |
| --- | --- | --- |
| Machine | One broker, network device and capacity budget | Keep administration and resource limits in one place. |
| Repository | Reuse approved policy, verified read-only image and immutable inputs within their permission scope | Reduce setup work without retaining mutations from previous PRs. |
| PR preview | One confirmed launch for an exact revision and reviewer | New writable state and hostname on every launch. Repeated requests with the same operation ID do not consume another slot. |
| Trusted development | Keep worktrees on the developer's machine. | This is a separate development decision. Never attach a PR guest to personal worktrees or credentials. |

Let the operator cap simultaneous guests, CPU, memory and maximum lifetime. Repository policy can narrow those limits and select an approved offline recipe. Start with one concurrent guest per machine. Return `busy` when full. Never queue a launch that might start after the reviewer leaves. Recheck approval at admission. Never silently put two PRs in the same guest when capacity is exhausted. The guest-sharing unit is fixed in v1.

**Inside the VM.** Boot one pinned source snapshot. A small launcher starts its services and connects a private channel to the one approved HTTP listener on guest loopback. The app can use an internal database, worker and API. The host maps each preview name to exactly one launch and channel. The guest never chooses a destination on Tower. No Git worktree manager, nested Parcela server, second proxy, DNS, TLS or Tailscale registration inside the VM. Keep any separate frontend and API behind the app's own entry point.

**Current versus target.** The [current dashboard capture](../docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview) and [team viewer](../examples/pr-review/team-previews.md) use guest Chromium and images. Their security properties do not carry over to direct delivery. The new release has one preview mechanism. Keep it disabled until [B10–B12](native-ingress-contract.md#one-execution-path-for-pull-requests) and the [direct browser tests](native-ingress-urls.md#proof-before-release) pass. GitHub metadata remains usable without a VM. Linux x86-64 with KVM remains the execution target. Do not silently send code to another machine.

## Clean installation

Ship a clean break from v0.14. No import tool, old configuration parser, compatibility service, backup workflow or fallback to an earlier release. The supported start is a fresh machine registration. The same procedure applies to Tower and the MacBook when replacement passes the release gates.

1. **Inventory.** Preview the precise Parcela paths, accounts, jobs, trust fingerprints, routes and active runs affected. Distinguish disposable settings and runtime state from worktrees, databases, snapshots and private integration keys. Stop on unclear ownership or mixed data. Never scan arbitrary home directories.
2. **Reset.** At the authorized cutover, stop verified Parcela runs and remove obsolete Parcela binaries, generated Caddy configuration, relay rules, service definitions, old account settings, reservations and sessions. Resuming after interruption must be safe. Leave unrelated Caddy sites, host Tailscale identity, other apps, credentials, source and project data alone. Retire an exact old trust anchor only with separate confirmation.
3. **Install.** Enroll accounts from scratch. Use a fresh issuer and explicitly confirm trust. Re-enter needed settings and credentials. Open each checkout with `parcela up`. Do not reuse old IDs, grants, private keys or browser sessions. Never infer a data directory from a recycled ID.
4. **Verify.** Test local HTTPS first. On Tower enroll one Parcela device only after verifying dedicated DNS, certificate and cookie boundaries. Verify authorized and denied browsers, then remove only the obsolete Parcela handlers from Tower's front proxy. Confirm the old path can no longer serve the apps. On the MacBook, start local only. No remote enrollment unless requested.
5. **Uninstall.** Drain routes, sign out the Parcela device, remove owned jobs and sockets and report outstanding trust and DNS cleanup. Preserve source and application data.

## Delivery and release gates

[Recorded results and remaining verification](native-ingress-evidence.md) distinguish reference behavior from candidate results.

| Gate | Required outcome | Tracking |
| --- | --- | --- |
| A · Baseline | Convert Caddy-specific live tests to behavioral assertions. Record v0.14 results and test counts. Prove the WebSocket regression before replacement. | [PARC-98](https://vostro.lostcoords.com/i/lostcoords/PARC-98), [PARC-96](https://vostro.lostcoords.com/i/lostcoords/PARC-96) |
| B · Native forwarding | Route two worktrees, keep HMR alive through churn and cancel only the withdrawn grant. Pass the HTTP matrix with unchanged HTML. Gate optional widget injection separately. | [PARC-99](https://vostro.lostcoords.com/i/lostcoords/PARC-99) |
| C · Trust | Issue exact-name certificates, rotate leaf, intermediate and operator chains, verify browser trust and remove the intended root. | PARC-99, PARC-17 |
| D · Installation | Prove a fresh install, account enrollment, OS-native listener verification, quotas and forced recovery with two real users on both host platforms. | [PARC-100](https://vostro.lostcoords.com/i/lostcoords/PARC-100), PARC-5 |
| E · Remote dashboard | Pass pairing, cross-account denial, revocation and cold boot with no desktop login. Test a Mac with its own active local dashboard. | [PARC-92](https://vostro.lostcoords.com/i/lostcoords/PARC-92) |
| E · Network and reviews | Prove LAN, Service names, wildcard names, review access, crash and retirement separately. Gate each optional capability independently. Confirm no cross-account control. | [PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101), PARC-18, PARC-87 |
| F · Replacement | Validate clean replacement, fresh install and uninstall from release archives. Remove Caddy paths, document changed defaults and run site checks. | [PARC-102](https://vostro.lostcoords.com/i/lostcoords/PARC-102) |

Begin with A. B and C can proceed in parallel with D after agreement on the [machine contract](native-ingress-contract.md). E requires B through D. F requires local parity and a passing E gate for each shipped integration. An unverified optional integration stays disabled and must be called out as unavailable in release notes. Keep the current maintained backend in the released product until replacement gates pass. Keep the native implementation isolated during development. Reconcile the working agreement before enabling the new installer or switching the production backend. The PRD alone changes no execution permissions.

Before release, update README, CLI help and JSON schema, agent skill, install prompt, Kiln guides and architecture diagrams, generated Markdown and API catalog, dashboard help, troubleshooting, privacy, examples, notices, Homebrew and infrastructure recipes. Exercise real setup and removal commands from the docs. Publish a compatibility table with actual tested OS versions and remaining optional prerequisites. Do not claim an integration passed on a physical device from a simulated test.

Project VM reuse and cold handoff remain separately tracked by PARC-65 and PARC-67. They do not block replacement of the proxy. Publishing a release, changing Tower and modifying tailnet policy are separate operations.
