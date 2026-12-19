# Parcela architecture refactor and simplification

**Product requirements · 19 December 2026 · proposed breaking release after v0.14.0**

[Decision](#decision) · [Developer experience](#developer-experience) · [Architecture](#architecture) · [Sharing](#sharing-and-identity) · [URL tradeoffs and other proxies](native-ingress-urls.md#url-and-listener-decisions) · [Reviews](#review-and-agent-workflows) · [Clean installation](#clean-installation) · [Release gates](#delivery-and-release-gates) · [Boundary review](native-ingress-contract.md#boundary-review) · [Engineering contract](native-ingress-contract.md) · [Vostro PARC-97](https://vostro.lostcoords.com/i/lostcoords/PARC-97)

## Decision

Ship **one Parcela executable per platform, one administrator-provisioned installation per machine, one native Rust HTTPS service and one registration per participating OS account**. Use the same setup on a laptop and on Tower. Developers run normal commands without elevation. A machine with one developer has one enrolled account. A second account adds a namespace and a private execution agent, with no additional HTTPS server.

Replace Caddy for Parcela traffic. Use maintained HTTP, TLS and certificate libraries. Implement the small set of proxy policies that Parcela owns. Remove the separate Caddy download, admin socket, config renderer, per-user HTTPS servers, local relay and domain bridge from the final product. An unrelated operator proxy can continue serving its own sites.

**What changes for the user.** An administrator installs Parcela once. The developer runs `parcela up` in a checkout and receives a local URL. The same command on a second checkout gives it a distinct origin and leaves the first browser session connected. Publishing is a separate choice. Ordinary users never configure the proxy.

**One way to share.** Every run starts local. Select the running app and share it with a LAN or tailnet audience. Tailnet access uses one embedded Parcela device per installation. All accounts, worktrees and review links use that same device. No Tailscale software, login, domain or internet access is required for local development.

The [v0.14 architecture](../docs/app/views/pages/architecture.html.md) and [sharing specification](sharing.md) document the current system. No installation, trust, route or credential changes follow from accepting this document. Commands below describe the target CLI.

### What the independent review changed

**Start with local development.** Prove native routing, browser isolation, recovery and local machine enrollment first. Keep remote sharing and review execution disabled in the new build until each has passed its own tests. Keep the released product on its maintained backend during this work. There is no runtime backend selector.

- One trusted dashboard per account handles all privileged actions. The widget only shows context and links to the dashboard. The app never receives a control credential.
- A workspace owns stable origins and data. Its services can restart independently. A browser grant can end while the app stays up. A browser can retain data after the grant ends.
- One review service owns all untrusted execution. The dashboard lists PRs and hands off to the viewer. One person and a team use the same approval, resource and frame-delivery checks.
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
| Machine operator | Set access policy in one place | One installer, service status, enrollment list and network policy. Operators can disable an audience without editing checkouts. |
| Teammate | Open exactly the intended app | A browser sees the app or a clear admission state. A shared link conveys no dashboard or shell authority. |
| Reviewer | Inspect a specific change without starting branch code on the host | GitHub sign-in, exact-revision approval and explicit launch lead to a bounded offline guest. |
| Maintainer | Diagnose a broken URL from one report | Identify its owner, current run, route state, failed check and next action without exposing secrets. |

**Scope.** The replacement covers local development and the dashboard on supported Linux and macOS hosts. Sharing and the review service are separately gated. VM execution requires Linux x86-64 and KVM. Design the data model now for later cold handoff and trusted project VMs. Defer hosted accounts, a cloud control plane, automatic PR execution, public tunnels, arbitrary proxy configuration, HTTP/3, a second rootless setup and memory snapshots. A developer without administrator approval cannot install this release. Record that tradeoff in onboarding.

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

- **Setup.** Run `init` once per project if no configuration exists. Review project commands, setup hooks, named ports, credentials and data policy. Offer a copyable setup prompt in the same flow so an agent can adapt an unfamiliar stack. Keep app-specific commands in `parcela.yaml`.
- **Launch.** The account agent validates the selected worktree, reserves names and ports, starts its supervisor and waits for service readiness. Publish only verified endpoints. An HTTP environment becomes locally usable after the edge acknowledges the route. If the owner stops while the edge is unavailable, block upstream access immediately and finish cleanup without waiting indefinitely for an acknowledgment. Worker-only runs require no certificate or route. A failed optional share leaves a working local app available with a visible warning.
- **Work in parallel.** `create signup` makes a sibling checkout and prints its path. Run `up` there to start it. Git worktrees and jj workspaces each retain their own workspace ID, stable names, process graph, logs and data directory. Branch renames preserve URLs. An inferred collision gets a stable alternative such as `signup-2`. An explicit collision fails before any route changes.
- **Data.** Offer one PostgreSQL server with separate databases and roles for trusted worktrees as a documented recipe. Separate queues, caches, storage paths and callbacks explicitly. Projects can choose Compose per workspace. The dashboard can save and restore declared data. No automatic external database cloning, schema rewriting or production credentials.
- **Return.** A stopped local bookmark can link to the reserved dashboard. Show the owner the current checkout, commands, setup hooks and data policy there. Require a fresh confirmation if any changed. Keep the original tab's path, query and fragment in that tab. With no account agent, show a generic 503 and the local `parcela ui` command. No GET, preview, health check or shared visitor starts code.
- **Stop.** `down` withdraws routes and stops processes while preserving edits and data. The dashboard previews cleanup, hooks and Git state. Workspace discard, runtime deletion and teardown require separate explicit user actions.

### Keep the command surface small

| Intent | Target CLI | Behavior |
| --- | --- | --- |
| Prepare a project | `init` | Preview the project file before writing it. Never execute setup hooks here. |
| Work on another task | `create NAME` | Create a worktree or jj workspace. Use Git or jj directly for custom branch and revision choices. |
| Run the current checkout | `up`, `down` | `up` waits for readiness, prints local URLs and returns. Repeating it reports the same run. `down` ends shares before stopping processes. |
| Inspect it | `status`, `logs` | Bare `parcela` shows status and the next action. `status --json` includes URLs, readiness, service failures and share expiry for automation. |
| Grant or end access | `share lan`, `share tailnet`, `unshare` | Select one running HTTP endpoint. Prompt only if ambiguous, require a service name when noninteractive. Show the exact URL, audience and end time. |
| Manage the workspace | `ui` | Browser approvals, service restart, settings, logs, snapshots, cleanup and PR review. No parallel fleet of administrative commands. |
| Fix setup | `doctor`, `trust` | Diagnose without mutating. Install trust only after an explicit OS prompt. |

The entire routine loop is `up`, `status`, `logs` and `down`. Resolve the workspace from the checkout. Keep `-C` for automation and `-w ID` when the checkout is gone. Support `status --wait` on an observed run and `--if-run ID` on `down` and `unshare` so a delayed cleanup cannot stop a successor. Drop background switches, launch-time sharing flags, network environment overrides, saved share defaults, arbitrary listener selection and proxy management. `up` always starts locally. Running `up` on an already shared workspace reports that grant, without extending it. `unshare` ends it. Keep project commands in the project's own tooling.

Administrators use `install` to provision or reconcile machine policy and `uninstall` to remove it. `install --plan` previews the exact changes. Enroll or disable another account, connect the installation to its tailnet and assign DNS in this same setup flow. A protected policy file supports repeatable infrastructure provisioning. Ordinary developers never need to choose a provider, run a daemon command or edit that file.

## Architecture

One distributable can run several processes with different privileges. The machine service owns listeners, TLS termination, namespace reservations, route leases, network policy and admission limits. The account agent owns private state, verified app connections, dashboard actions and process supervision. The machine service has no general-purpose command execution API.

```mermaid
flowchart TB
  Local["Local browser"] -->|"Loopback 1443 or assigned 443"| Edge["Parcela edge · TLS and listener policy"]
  Phone["LAN browser"] -->|"LAN IP 1443 or 443"| Edge
  Peer["Teammate"] -->|"HTTPS to app hostname"| Node["One embedded Parcela device · TCP 443"]
  Reviewer["Reviewer"] -->|"HTTPS to review hostname"| Node
  Node -->|"Private TLS stream and peer identity"| Edge
  Issuer["Local issuer"] -->|"Local leaves"| Edge
  Edge -->|"Registered app or dashboard"| Check["Authority, audience and lease"]
  Check -->|"Private channel"| Agent["davafons agent"]
  Check -->|"Private channel"| Other["xyaman agent"]
  Edge -->|"Exact review origin"| Review["Review service"]
  Agent -->|"Verified backend"| A["davafons app"]
  Other -->|"Verified backend"| B["xyaman app"]
  Review -->|"Private channel"| VM["Offline PR guest"]
  Review -->|"HTTPS 443"| GitHub["GitHub"]
```

The machine service terminates all TLS. Only the loopback listener accepts dashboard names. A single embedded device accepts private TCP 443 independently of the host's own listeners. DNS points to the device IP. The edge validates the listener, exact hostname, owner and access grant before handing a request to the appropriate account. The guest has no public route or network adapter. See the [listener matrix](native-ingress-contract.md#listeners-and-authorities).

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
| Account · `~/.config/parcela/config.yaml` | Widget, limits within quota, data location, private integration references | Other accounts' bindings or trust policy |
| Project · `parcela.yaml` | Services, dependencies, tasks, hooks, runtime variables, health checks, declared data and optional tenant support | Sharing grants, arbitrary proxy targets, CA policy or review authority |
| Run | Explicit selection, generation, desired audience and deadline | Permission beyond operator policy |

Ship one typed schema per file with examples, validation, field-level errors and a stable plan format. The installer generates the machine file. A laptop user should never need to edit it. Account and project config never enter a privileged configuration parser as executable instructions.

## Sharing and identity

**Open decision on readability.** These examples illustrate the current B3 baseline. Before freezing the name format, compare [eight allocation policies](native-ingress-urls.md#name-options), including readable trusted project names. The deciding question is whether reusing a trusted label means consenting to the same browser state after a reset. A collision check cannot answer that.

| Example | Who sets it up | Admission |
| --- | --- | --- |
| `https://shop-k4h7nv9q.localhost:1443` | Parcela allocates a readable name and permanent random suffix for this reservation | Local machine. Other local users may reach native app ports. |
| `https://shop-p3v6wc8m.localhost:1443` | Second account or another checkout has a separate reservation | Distinct browser origin. |
| `https://shop-k4h7nv9q.local:1443` | Operator permits a private interface and the owner chooses `share lan` | Browser approval and independent trust in the local CA. |
| `https://shop-k4h7nv9q.dev-a.example` | Owner chooses `share tailnet` | Private device, network grant and browser approval for the endpoint and run. |
| `https://shop-p3v6wc8m.dev-b.example` | Same device, separate user and cookie boundary | The second owner approves browsers independently. |
| `https://review-r8wp3j6n.example.org` | Operator reserves a viewer origin outside both app sites | GitHub identity, repository policy and a viewer session. |

Keep labels short and human-readable in the dashboard and CLI. The generated suffix belongs to the reservation, survives restarts and branch changes and changes after deletion or a clean install. The examples abbreviate opaque IDs. This trades perfectly short URLs for safe reuse of common project names without importing browser state. The same rule applies to the dashboard and viewer.

### One device for the installation

The operator connects Parcela to a tailnet once, only if remote sharing is needed. The embedded network client signs in as its own device, such as `parcela-tower`. The host can have Tailscale installed, signed out or absent. Parcela never changes the host's Tailscale settings, uses its daemon, registers Tailscale Services, programs Serve or enables Funnel. One installation has one device identity even with two OS accounts. A second computer gets its own identity only when enrolled.

This follows [Rex's built-in remote access](https://www.superlogical.com/rex/docs/linux/remote-access). An operator can grant private access to Parcela independently of Tower's SSH and staging services. A single IP and port give one network audience. They cannot express different permissions for each app. Parcela enforces those at the browser and route level. An account label identifies the publisher, never the visitor. Applications keep their own authentication.

**One-time cost for tailnet URLs.** Unlike a single server UI, separate apps need separate hosts. [Cookies cross port boundaries](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5). Use one operator-provided wildcard per permitted account zone pointing at the same private device address, with matching certificate coverage. The installer prints and verifies records, certificate status and device identity. It never asks for broad DNS or tailnet administration credentials. No new DNS records, certificates, network devices or ACL edits when worktrees change. Keep unrelated apps, the viewer and production logins on separate registrable domains. The current Tower suffixes under `lostcoords.com` share a parent cookie scope. Do not cut over to those suffixes without a domain review. If the operator has no suitable DNS and certificate, tailnet sharing stays unavailable. LAN and local HTTPS remain usable.

**Share after launch.** At `up`, reserve the exact eligible origins and pass them to the developer process for host, redirect and CSRF configuration. Reservation publishes nothing. At `share`, validate the selected audience and endpoint against the running configuration. If it lacks that origin, report `restart_required` and ask for an explicit local restart. Never widen a host allowlist, change an existing PID, expose a sibling API or switch audiences silently. Report a verified route and a working application separately.

### Consent rules

1. No project, environment variable or saved preference can publish an app. Sharing requires an explicit action on a healthy run. A new run always starts local.
2. A grant records workspace, service, run generation, audience, hostname and deadline. Permit one external audience per endpoint. Require withdrawal before switching audiences. A service restart can retain the grant within the same run and deadline. A reboot, stop, policy change removing access or loss of identity ends it.
3. `unshare` closes the endpoint to remote visitors, cancels live streams and leaves the local app running. It also clears pending requests and approvals for that grant. Stopping an app leaves the installation's device enrolled.
4. **Browser access** shows code, hostname, project, scope and expiration. Owners can approve, deny or revoke. Require browser approval for LAN and tailnet apps even when network policy permits the peer. Pairing and CA trust are independent.
5. Keep the dashboard loopback-only with an account-specific origin and single-use sign-in. Defer built-in remote dashboard access to PARC-92. An SSH tunnel must preserve the remote account’s hostname, CA validation and browser isolation, and avoid the client’s local listener. Do not advertise a remote path until verified. No dashboard links in app widgets on shared hosts or GitHub checks.

### Dashboard and widget

Keep the [existing dashboard workflows](../docs/app/views/pages/cli.html.md#ui). Show **Environments**, **Projects**, **Routes**, **Browser access**, **Pull requests** and **Settings**. A single expanded route shows owner, service, exact URL, transport, authentication, status, expiry and remedy. Distinguish a ready app, a route published on the host and a link verified from a second device. Never infer the third from the first two.

**Settings** shows read-only machine policy and editable personal preferences. The dashboard never prompts for root. A compact health panel shows service and agent versions, trust fingerprint, certificate expiry, last successful lease renewal and quota usage. **Issues** offers safe actions based on evidence such as resume, inspect logs or complete an interrupted stop. Unknown ownership never becomes a one-click destructive action.

Make the widget read-only. Local views can show service status and an ordinary link to the reserved dashboard, with no ticket, return URL or bearer in the link. Exclude logs, start, stop, approval and environment contents. Shared visitors get no dashboard link. Suppress the widget for review, third-party frames and authenticated control pages. Keep app CSP and unsupported response bodies intact.

## Review and agent workflows

| Lifetime | Durable identity | Stop, expiry or handoff |
| --- | --- | --- |
| Workspace | Account enrollment, repository, worktree, name, edits and declared data | Remains registered until explicit removal. Record the current branch, diff and test evidence. |
| Run | Unique generation, supervisor or guest, service graph, limits and backend identities | Withdraw routes, stop jobs and release compute. Keep workspace state. |
| Endpoint publication | Workspace run, service, listener and monotonically increasing publication revision | A service replacement withdraws only its own streams. Reattach after fresh verification with a higher revision. |
| Share | Endpoint, generation, audience, approved browser if applicable, deadline | Cancel new and existing access for that grant. A new run requires an explicit share. |
| Agent session | Workspace, writer generation and permitted operations | Stop owned jobs and invalidate tools before handing off the writer. |
| Review | Repository ID, PR number, exact head and base, reviewer, browser, guest and expiry | Destroy guest and invalidate frames, input and observer permissions. Keep a minimal audit record. |

### Trusted changes

A human or authorized agent creates an independently editable checkout, starts a run and can leave its URL and diagnostics for review. The supervisor owns the processes after the CLI exits. Reopening a stopped workspace uses current commands and data policy. A workspace can outlive several runs and branches. Losing a lease never deletes files.

For a future agent handoff, freeze new writes, stop old jobs, commit a handoff record with source identity, edits, selected fixtures and test results, then issue the next writer generation. A failed transition leaves the workspace locked for inspection. Never claim exclusive native filesystem access against arbitrary processes under the same OS user. Enforce hard isolation in a guest.

Native execution remains the default for trusted code. A later trusted project guest can host several worktrees **only** if all may read and change one another's state and share an owner, repository, image, network policy and credential scope. Start with cold resume from retained disk. [Existing measurements](../examples/pr-review/capacity.md) cover tiny test applications. Measure real Rails and JavaScript stacks before choosing guest quotas. Require explicit selection and source-transfer approval for a remote runner. Unsupported isolation stops the request.

### GitHub previews

**Two browsers, two roots.** `https://review.example.org/acme/shop/pull/42` opens Parcela's own viewer on the reviewer's machine. The application runs at `/` in a separate browser inside an offline guest. The viewer path is never prepended to assets, API routes, redirects or WebSocket requests. Share an approved view of the rendered result, never a direct route to branch code. See [the request flow and compatibility limits](native-ingress-urls.md#where-the-app-actually-starts).

```mermaid
sequenceDiagram
    participant GH as GitHub
    participant Viewer as Private review viewer
    participant R as Reviewer
    participant VM as Disposable guest
    participant O as Observer
    Viewer->>GH: Read allowed repository and current revision
    R->>GH: Approve the exact commit independently
    R->>Viewer: Sign in and inspect revision
    Viewer->>GH: Verify identity, authority, approval and source
    Viewer-->>R: Present head, base, image and expiry
    R->>Viewer: Confirm one launch
    Viewer->>VM: Supply verified files and trusted image
    VM-->>R: Browser frames through viewer
    O->>Viewer: Request view-only access
    R->>Viewer: Approve this pending browser for this run
    Viewer-->>O: Frames while authorized
    GH-->>Viewer: Changed head or revoked approval on recheck
    Viewer->>VM: Cancel input and destroy guest
    Viewer-->>GH: Optional check completion
```

Replace the two execution paths with one private review service. The dashboard can show a read-only inbox without any launch or Checks permission. For execution, a personal reviewer uses exactly the same GitHub sign-in, approval and viewer as a team. The dedicated non-login review identity owns the credentials and guest queue. Every launch gets a fresh offline guest. The optional GitHub check writer is separate from read permission. No automatic launch on webhook, link or poll. Keep personal credentials out of the machine edge.

The [current dashboard capture](../docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview) and [current team viewer](../examples/pr-review/team-previews.md) are evidence for the new flow. They have different authorization checks today. Linux x86-64 with KVM remains the execution target. Other installations can develop locally with previews unavailable. Never silently transfer source to another machine.

A PR link locates a repository and PR. Opening, polling or commenting never launches code. Revalidate the approved head, base and reviewer on confirmation, periodically and before returning frames. Keep existing author, fork, default branch, draft and self-approval restrictions. Destroy the VM and its browser before reusing capacity. Never route raw PR HTML to the user's browser. Only the initiating browser can send inputs. One observer may receive frames after approval of its exact pending request. Expire stale requests and reject delayed approvals.

Preserve the current 60-second confirmation, 60-second idle and five-minute maximum guest lifetimes. Release capacity and reconcile checks on failure, restart, suspend and reboot. No host mounts, network, personal credentials or container sockets in review guests. A reviewer who wants further edits creates a separate trusted workspace from an explicitly reviewed revision. An observer cannot promote a guest or inherit its access.

## Clean installation

Ship a clean break from v0.14. No import tool, old configuration parser, compatibility service, backup workflow or fallback to an earlier release. The supported start is a fresh machine registration. The same procedure applies to Tower and the MacBook when replacement passes the release gates.

1. **Inventory.** Preview the precise Parcela paths, accounts, jobs, trust fingerprints, routes and active runs affected. Distinguish disposable settings and runtime state from worktrees, databases, snapshots and private integration keys. Stop on unclear ownership or mixed data. Never scan arbitrary home directories.
2. **Reset.** At the authorized cutover, stop verified Parcela runs and remove obsolete Parcela binaries, generated Caddy configuration, relay rules, service definitions, old account settings, reservations and sessions. Resuming after interruption must be safe. Leave unrelated Caddy sites, host Tailscale identity, other apps, credentials, source and project data alone. Retire an exact old trust anchor only with separate confirmation.
3. **Install.** Enroll accounts from scratch. Use a fresh issuer and explicitly confirm trust. Re-enter needed settings and credentials. Open each checkout with `parcela up`. Do not reuse old IDs, grants, private keys or browser sessions. Never infer a data directory from a recycled ID.
4. **Verify.** Test local HTTPS first. On Tower enroll one Parcela device only after verifying dedicated DNS, certificate and cookie boundaries. Verify authorized and denied browsers, then remove only the obsolete Parcela handlers from Tower's front proxy. Confirm the old path can no longer serve the apps. On the MacBook, start local only. No remote enrollment unless requested.
5. **Uninstall.** Drain routes, sign out the Parcela device, remove owned jobs and sockets and report outstanding trust and DNS cleanup. Preserve source and application data.

## Delivery and release gates

| Gate | Required outcome | Tracking |
| --- | --- | --- |
| A · Baseline | Convert Caddy-specific live tests to behavioral assertions. Record v0.14 results and test counts. Prove the WebSocket regression before replacement. | [PARC-98](https://vostro.lostcoords.com/i/lostcoords/PARC-98), [PARC-96](https://vostro.lostcoords.com/i/lostcoords/PARC-96) |
| B · Native forwarding | Route two worktrees, keep HMR alive through churn and cancel only the withdrawn grant. Pass the HTTP and widget matrix. | [PARC-99](https://vostro.lostcoords.com/i/lostcoords/PARC-99) |
| C · Trust | Issue exact-name certificates, rotate leaf, intermediate and operator chains, verify browser trust and remove the intended root. | PARC-99, PARC-17 |
| D · Installation | Prove a fresh install, account enrollment, OS-native listener verification, quotas and forced recovery with two real users on both host platforms. | [PARC-100](https://vostro.lostcoords.com/i/lostcoords/PARC-100), PARC-5 |
| E · Network and reviews | Pass LAN, embedded tailnet, wildcard DNS, review access, crash and retirement tests. Gate each optional capability independently. Confirm no cross-account control. | [PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101), PARC-18, PARC-87 |
| F · Replacement | Validate clean replacement, fresh install and uninstall from release archives. Remove Caddy paths, document changed defaults and run site checks. | [PARC-102](https://vostro.lostcoords.com/i/lostcoords/PARC-102) |

Begin with A. B and C can proceed in parallel with D after agreement on the [machine contract](native-ingress-contract.md). E requires B through D. F requires local parity and a passing E gate for each shipped integration. An unverified optional integration stays disabled and must be called out as unavailable in release notes. Keep the current maintained backend in the released product until replacement gates pass. Keep the native implementation isolated during development. Reconcile the working agreement before enabling the new installer or switching the production backend. The PRD alone changes no execution permissions.

Before release, update README, CLI help and JSON schema, agent skill, install prompt, Kiln guides and architecture diagrams, generated Markdown and API catalog, dashboard help, troubleshooting, privacy, examples, notices, Homebrew and infrastructure recipes. Exercise real setup and removal commands from the docs. Publish a compatibility table with actual tested OS versions and remaining optional prerequisites. Do not claim an integration passed on a physical device from a simulated test.

Project VM reuse and cold handoff remain separately tracked by PARC-65 and PARC-67. They do not block replacement of the proxy. Publishing a release, changing Tower and modifying tailnet policy are separate operations.
