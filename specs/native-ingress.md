# Parcela architecture refactor and simplification

**Product requirements · 19 December 2026 · proposed breaking release after v0.14.0**

[Decision](#decision) · [Developer experience](#developer-experience) · [Architecture](#architecture) · [Sharing](#sharing-and-identity) · [Reviews](#review-and-agent-workflows) · [Migration](#breaking-changes-and-migration) · [Release gates](#delivery-and-release-gates) · [Engineering contract](native-ingress-contract.md) · [Vostro PARC-97](https://vostro.lostcoords.com/i/lostcoords/PARC-97)

## Decision

Ship **one Parcela executable per platform, one administrator-provisioned installation per machine, one native Rust HTTPS service and one registration per participating OS account**. Use the same setup on a laptop and on Tower. Developers run normal commands without elevation. A machine with one developer has one enrolled account. A second account adds a namespace and a private execution agent, with no additional HTTPS server.

Replace Caddy for Parcela traffic. Use maintained HTTP, TLS and certificate libraries. Implement the small set of proxy policies that Parcela owns. Remove the separate Caddy download, admin socket, config renderer, per-user HTTPS servers, local relay and domain bridge from the final product. An unrelated operator proxy can continue serving its own sites.

**What changes for the user.** An administrator installs Parcela once. The developer runs `parcela up` in a checkout and receives a local URL. The same command on a second checkout gives it a distinct origin and leaves the first browser session connected. Publishing is a separate choice. Ordinary users never configure the proxy.

The [v0.14 architecture](../docs/app/views/pages/architecture.html.md) and [sharing specification](sharing.md) document the current system. No installation, trust, route or credential changes follow from accepting this document. Commands below describe the target CLI.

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

**Scope.** First ship the native replacement for existing local development, dashboard, sharing and review ingress on supported Linux and macOS targets. Retain Linux x86-64 restrictions on the experimental VM runner. Design the data model now for later cold handoff and trusted project VMs. Defer hosted accounts, a cloud control plane, automatic PR execution, public tunnels, arbitrary proxy configuration, HTTP/3, a second rootless setup and memory snapshots. A developer without administrator approval cannot install this release. Record that tradeoff in onboarding.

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
3. Start with loopback HTTPS on `127.0.0.1:1443` only. The operator can explicitly assign loopback 443 for portless URLs. Binding failure names the listener and remedy. No takeover, hidden fallback or implicit LAN listener.
4. Explain trust and display the CA fingerprint. Only `parcela trust` on a terminal with explicit OS approval installs trust. Declining leaves HTTPS available for clients using the exported CA. Automation receives instructions, never an interactive trust attempt.
5. `parcela doctor` verifies compatibility, account registration, service reachability, listener, certificate and trust status. It separates required failures from optional integrations.

On Tower the installer is invoked by the managed infrastructure configuration using the same artifact and plan. Ansible and mise are operator tools. Neither belongs in the developer onboarding requirements. Keep one authoritative version and reject a second writable copy shadowing the system executable.

### Run and return to a project

```sh
parcela init --prompt
parcela up --detach
parcela create signup --new-branch feature/signup --up --no-share
parcela status
parcela ui
```

- **Setup.** A developer can also run `parcela init` manually. Review project commands, setup hooks, named ports, credentials and data policy. The prompt lets a coding agent adapt an unfamiliar stack. Keep app-specific commands in `parcela.yaml`.
- **Launch.** The account agent validates the selected worktree, reserves names and ports, starts its supervisor and waits for service readiness. Publish only verified endpoints. An HTTP environment becomes locally usable after the edge acknowledges the route. If the owner stops while the edge is unavailable, block upstream access immediately and finish cleanup without waiting indefinitely for an acknowledgment. Worker-only runs require no certificate or route. A failed optional share leaves a working local app available with a visible warning.
- **Work in parallel.** Git worktrees and jj workspaces each retain their own workspace ID, stable names, process graph, logs and data directory. Branch renames preserve URLs. An inferred collision gets a stable alternative such as `signup-2`. An explicit collision fails before any route changes.
- **Data.** Offer one PostgreSQL server with separate databases and roles for trusted worktrees as a documented recipe. Separate queues, caches, storage paths and callbacks explicitly. Projects can choose Compose per workspace. `snapshot` and `restore` cover declared data only. No automatic external database cloning, schema rewriting or production credentials.
- **Return.** A registered stopped local bookmark displays an owner start action after authorization. After a reboot with no agent, return a generic 503 prompting the owner to run `parcela ui` on the host. Revalidate the reservation and require confirmation before launch. Preserve path, query and fragment locally. Never execute code on a GET, link preview or health check. A shared visitor cannot start a stopped app.
- **Stop.** `down` withdraws routes and stops processes while preserving edits and data. `rm --dry-run` reports cleanup, hooks and Git state. Workspace discard, runtime deletion and teardown require separate explicit user actions.

### Keep the command surface small

| Task | Target surface | Authority |
| --- | --- | --- |
| Install, update, inspect or remove the machine installation | `install`, `install --plan`, `server status`, `uninstall` | Operator for writes. Package updates use the same reconciliation path. |
| Enroll or disable an OS account | `account add USER`, `account list`, `account disable USER` | Operator. Disabling removes active ingress and sessions, preserves data. |
| Set listeners, zones, credentials and quotas | `config check --system`, `config apply --system FILE` | Operator. Show a redacted diff and refuse conflicting changes. |
| Configure the developer experience | `config`, `ui`, `trust`, `doctor` | Enrolled account. Cannot widen operator policy. |
| Work on a task | `up`, `down`, `restart`, `create`, `status`, `logs`, `task`, `wait` and existing data commands | Workspace owner. CLI, dashboard and agent use the same operations. |
| Inspect and grant access | `sharing`, explicit launch flags, `devices`, dashboard | Owner subject to machine policy. |
| Review a PR | Dashboard inbox or private review viewer | Repository policy and explicit reviewer decision. |

Bare `parcela` shows the current project and next action. Keep useful automation commands such as `context` and JSON output. Group advanced functions in help. Remove public proxy process-management commands, relay commands, per-account daemon port selection and privileged self-update prompts. `autostart` becomes a per-workspace restore preference, separate from machine service startup.

## Architecture

One distributable can run several processes with different privileges. The machine service owns listeners, TLS termination, namespace reservations, route leases, network policy and admission limits. The account agent owns private state, verified app connections, dashboard actions and process supervision. The machine service has no general-purpose command execution API.

```mermaid
flowchart TB
  Local["Local browser"] -->|"Loopback 1443"| Edge["Parcela edge · TLS and listener policy"]
  Phone["LAN browser"] -->|"LAN IP 1443 or 443"| Edge
  Peer["Tailnet device"] -->|"Service IP 443"| Forward["TCP to loopback 24443"]
  Forward --> Edge
  Reviewer["Reviewer"] -->|"Review Service IP 443"| RT["TCP to loopback 24445"]
  RT --> Edge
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

All listeners belong to the same native edge. Only the local listener accepts dashboard names. Each account Service has a distinct destination. The example shows one app destination and the separate review path. The guest has no public route or network adapter. See the [listener matrix](native-ingress-contract.md#listeners-and-authorities) for temporary Serve links and exact ownership.

**How a checkout goes live**

```mermaid
sequenceDiagram
    participant CLI as CLI or dashboard
    participant Agent as Account agent
    participant Owner as Workspace supervisor
    participant App as App
    participant Edge as Machine edge
    CLI->>Agent: Start selected workspace
    Agent->>Edge: Reserve eligible names for this account
    Agent->>Owner: Begin a new run generation
    Owner->>App: Start services on leased ports
    Owner-->>Agent: Report readiness and listener identity
    Agent->>Edge: Publish verified endpoint and requested audience
    Edge-->>Agent: Return route lease or per-route failure
    Agent-->>CLI: Return local URLs and sharing status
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
| Account · `~/.config/parcela/config.yaml` | Widget, limits within quota, data location, sharing preferences, private integration references | Other accounts' bindings or trust policy |
| Project · `parcela.yaml` | Services, dependencies, tasks, hooks, runtime variables, health checks, declared data and optional tenant support | Sharing grants, arbitrary proxy targets, CA policy or review authority |
| Run | Explicit selection, generation, desired audience and deadline | Permission beyond operator policy |

Ship one typed schema per file with examples, validation, field-level errors and a stable plan format. The installer generates the machine file. A laptop user should never need to edit it. Account and project config never enter a privileged configuration parser as executable instructions.

## Sharing and identity

| Example | Who sets it up | Admission |
| --- | --- | --- |
| `https://shop.localhost:1443` and `https://signup-shop.localhost:1443` | First enrolled account holds the reserved short-name namespace | Local machine. Other local users may reach native app ports. |
| `https://shop.xyaman.localhost:1443` | Additional account has a reserved local suffix | Same machine, distinct browser origin. |
| `https://shop-davafons.local:1443` | Operator permits a LAN interface and owner opts in with `--lan` | Per-browser approval required. Optional explicit LAN 443. |
| Temporary node URL with assigned HTTPS port | Owner selects `--tailscale` on an allowed daemon | Tailscale Serve and network grants. No public Funnel. |
| `https://shop.davafons.lostcoords.com` and `https://signup-shop.davafons.lostcoords.com` | Operator assigns one wildcard and Service destination for davafons | Network policy and browser pairing by default. |
| `https://shop.xyaman.lostcoords.com` | Separate assignment for xyaman | Independent grant and browser approvals. |
| `https://review.example.com` | Dedicated reviewer origin and audience | GitHub authentication, repository policy and session authorization. |

Reserve the entire suffix of each additional account, including its apex, before app and tenant allocation. If the first owner already holds `xyaman.localhost`, refuse enrollment under that alias and offer a free alias in the plan. Never silently transfer or rename an origin. Disabling the first account leaves its short-name namespace reserved.

The account domain indicates ownership. It never identifies the visitor. Keep app-level authentication. No new DNS record, certificate order or Tailscale node per worktree. One [Tailscale Service](https://tailscale.com/docs/features/tailscale-services) per distinct account audience is the Tower target. Reuse the existing device daemon. A separate Service for the review origin is appropriate when its audience differs. DNS and externally trusted certificates stay operator-provisioned. Fresh installs need neither.

**Consent rules**

1. Start local by default. The owner can explicitly save a primary-project sharing preference. Require an explicit grant for previews. Show the resolved source and target audience before a shared launch.
2. `--no-share` overrides all account defaults and environment settings. Reject conflicting explicit flags. A policy conflict fails visibly without selecting a different network.
3. Bind each grant to a workspace, service, run generation, mode, hostname and deadline. Re-evaluate saved intent under current operator policy on every start. Preserve an explicit grant through a requested service restart only within the same run and original deadline. A new run or reboot never silently restores one-off sharing.
4. **Browser access** shows pending requests, code, hostname, project, requested scope and expiration. Owners can approve, deny or revoke. Pairing is separate from CA trust. Fresh domain shares require pairing unless both operator and owner explicitly allow network-only admission. A revoked grant closes existing streams for that grant.
5. Keep the dashboard loopback-only with an account-specific origin and single-use sign-in. Defer built-in remote dashboard access to PARC-92. An SSH tunnel must preserve the remote account’s hostname, CA validation and browser isolation, and avoid the client’s local listener. Do not advertise a remote path until verified. No dashboard links in app widgets on shared hosts or GitHub checks.

### Dashboard and widget

Keep the [existing dashboard workflows](../docs/app/views/pages/cli.html.md#ui). Show **Environments**, **Projects**, **Routes**, **Browser access**, **Pull requests** and **Settings**. A single expanded route shows owner, service, exact URL, transport, authentication, status, expiry and remedy. Distinguish a ready app, a route published on the host and a link verified from a second device. Never infer the third from the first two.

**Settings** shows read-only machine policy and editable personal preferences. The dashboard never prompts for root. A compact health panel shows service and agent versions, trust fingerprint, certificate expiry, last successful lease renewal and quota usage. **Issues** offers safe actions based on evidence such as resume, inspect logs or complete an interrupted stop. Unknown ownership never becomes a one-click destructive action.

Keep the in-page widget for trusted local browsers with explicit approval for controls. Domain viewers get read-only app context. LAN browsers get the minimal paired view and certificate instructions. Temporary Serve links get no widget. Keep the app's own CSP, assets, frames, APIs and dev-server upgrades intact.

## Review and agent workflows

| Lifetime | Durable identity | Stop, expiry or handoff |
| --- | --- | --- |
| Workspace | Account enrollment, repository, worktree, name, edits and declared data | Remains registered until explicit removal. Record the current branch, diff and test evidence. |
| Run | Unique generation, supervisor or guest, service graph, limits and backend identities | Withdraw routes, stop jobs and release compute. Keep workspace state. |
| Share | Endpoint, generation, audience, approved browser if applicable, deadline | Cancel new and existing access for that grant. A saved preference can authorize a new decision. |
| Agent session | Workspace, writer generation and permitted operations | Stop owned jobs and invalidate tools before handing off the writer. |
| Review | Repository ID, PR number, exact head and base, reviewer, browser, guest and expiry | Destroy guest and invalidate frames, input and observer permissions. Keep a minimal audit record. |

### Trusted changes

A human or authorized agent creates an independently editable checkout, starts a run and can leave its URL and diagnostics for review. The supervisor owns the processes after the CLI exits. Reopening a stopped workspace uses current commands and data policy. A workspace can outlive several runs and branches. Losing a lease never deletes files.

For a future agent handoff, freeze new writes, stop old jobs, commit a handoff record with source identity, edits, selected fixtures and test results, then issue the next writer generation. A failed transition leaves the workspace locked for inspection. Never claim exclusive native filesystem access against arbitrary processes under the same OS user. Enforce hard isolation in a guest.

Native execution remains the default for trusted code. A later trusted project guest can host several worktrees **only** if all may read and change one another's state and share an owner, repository, image, network policy and credential scope. Start with cold resume from retained disk. [Existing measurements](../examples/pr-review/capacity.md) cover tiny test applications. Measure real Rails and JavaScript stacks before choosing guest quotas. Require explicit selection and source-transfer approval for a remote runner. Unsupported isolation stops the request.

### GitHub previews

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

Keep [personal dashboard review](../docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview) and [private team review](../examples/pr-review/team-previews.md) as distinct policies on the same machine installation. The team viewer runs as a dedicated non-login identity. The machine service never obtains personal GitHub credentials. A read-only inbox can work without launch rights. Checks require a separate write grant. Do not add a hosted GitHub service or webhook requirement.

A PR link locates a repository and PR. Opening, polling or commenting never launches code. Revalidate the approved head, base and reviewer on confirmation, periodically and before returning frames. Keep existing author, fork, default branch, draft and self-approval restrictions. Prefer a fresh offline VM and browser for each launch. Never route raw PR HTML to the user's browser. Only the initiating browser can send inputs. One observer may receive frames after approval of its exact pending request. Expire stale requests and reject delayed approvals.

Preserve the current 60-second confirmation, 60-second idle and five-minute maximum guest lifetimes. Release capacity and reconcile checks on failure, restart, suspend and reboot. No host mounts, network, personal credentials or container sockets in review guests. A reviewer who wants further edits creates a separate trusted workspace from an explicitly reviewed revision. An observer cannot promote a guest or inherit its access.

## Breaking changes and migration

A clean replacement is allowed. The release must preserve user source and declared data. No compatibility daemon, permanent bridge, legacy parser on the request path or dual routing mode.

| Today | Replacement |
| --- | --- |
| Per-account Caddy, generated JSON, admin socket, file leases | One native service with in-memory generation-bound routes and authenticated account channels |
| Per-user `proxy.port`, `proxy.caddy` and port relay | Machine listener assignments. Optional direct 443, with no packet-filter redirect. |
| `sharing.domain_port` and unauthenticated HTTP bridge on 1480/1481 | Exact machine zone and TLS listener, optionally behind a Tailscale raw TCP forward |
| Per-account trust roots | One explicitly trusted machine CA for local names. Externally trusted domain keys stay separate. |
| `server refresh`, `proxy` alias, runtime self-updates and install-time Caddy download | One operator-owned managed release and version check |
| Global browser access assumptions, implicit sharing restoration | Separate account origins, expiring grants, re-evaluated preferences and new pairing |
| LAN approval survives matching restarts | Re-pair on a new run or after 12 hours. A persistent device identifier never grants access by itself. |
| Account registry, environment IDs, project files and data | Remain account-owned. Import identities, discard stale process and authorization records. |

1. **Plan.** Inventory accounts, active HTTP and worker runs, installation paths, old unit identities, launch agents, relay rules, ports, zones, trust fingerprints and unrelated listeners. An account agent must export private metadata under its owner. Report missing accounts or unreadable state. No machine-wide home-directory scan.
2. **Drain.** Coordinate a scheduled interruption. Block new registrations and stop the selected old HTTP runs with their original owners. Stop or explicitly reconcile incompatible worker generations. Do not infer that an unavailable owner stopped. Report the exact blocker.
3. **Provision.** Install machine identities, protected executable, policy and listener definitions. Remove only verifiably Parcela-owned obsolete units and relay rules. Leave unrelated Caddy installations, certificates, DNS and applications untouched.
4. **Import.** Each account imports its own workspace IDs, reservations, data locations and preferences using a transaction. Emit an actionable conflict list. Old grants, dashboard sessions, live route records and one-off shares do not migrate. An interrupted import can be rerun without duplicate identities or lost data.
5. **Verify.** Confirm the machine fingerprint before new trust. Remove a superseded root only by verified fingerprint with separate consent. Restore local runs first, then deliberately enable eligible shares. Test approved and denied clients, withdrawn names, re-pairing and absence of old exposure.
6. **Tower.** Keep `*.davafons.lostcoords.com` and `*.xyaman.lostcoords.com`. Prepare independent Service destinations, DNS and certificates. Move one zone at a time during a planned cutover. Verify the old address cannot serve the migrated app. Remove only that zone's previous front-proxy handler. Do not touch unrelated staging sites.
7. **Uninstall.** Drain tracked routes, remove owned services, sockets and published resources. Report remaining trust and operator resources. Retain project files and user data by default. Failed setup or upgrade resumes from the last verified step. No automatic fallback to an old listener.

## Delivery and release gates

| Gate | Required outcome | Tracking |
| --- | --- | --- |
| A · Baseline | Convert Caddy-specific live tests to behavioral assertions. Record v0.14 results and test counts. Prove the WebSocket regression before replacement. | [PARC-98](https://vostro.lostcoords.com/i/lostcoords/PARC-98), [PARC-96](https://vostro.lostcoords.com/i/lostcoords/PARC-96) |
| B · Native forwarding | Route two worktrees, keep HMR alive through churn and cancel only the withdrawn grant. Pass the HTTP and widget matrix. | [PARC-99](https://vostro.lostcoords.com/i/lostcoords/PARC-99) |
| C · Trust | Issue exact-name certificates, rotate leaf, intermediate and operator chains, verify browser trust and remove the intended root. | PARC-99, PARC-17 |
| D · Installation | Prove a fresh install, account enrollment, OS-native listener verification, quotas and forced recovery with two real users on both host platforms. | [PARC-100](https://vostro.lostcoords.com/i/lostcoords/PARC-100), PARC-5 |
| E · Network and reviews | Pass LAN, Serve, operator domains, review access, crash and retirement tests. Confirm no cross-account control. | [PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101), PARC-18, PARC-87, PARC-89 |
| F · Replacement | Validate the upgrade, fresh install and uninstall from release archives. Remove Caddy paths, document changed defaults and run site checks. | [PARC-102](https://vostro.lostcoords.com/i/lostcoords/PARC-102) |

Begin with A. B and C can proceed in parallel with D after agreement on the [machine contract](native-ingress-contract.md). E requires B through D. F requires E. Keep the current maintained backend in the released product until replacement gates pass. Update the repository working agreement explicitly at implementation kickoff to authorize native routing and the new installation command. The PRD alone changes no execution permissions.

Before release, update README, CLI help and JSON schema, agent skill, install prompt, Kiln guides and architecture diagrams, generated Markdown and API catalog, dashboard help, troubleshooting, privacy, examples, notices, Homebrew and infrastructure recipes. Exercise real upgrade and removal commands from the docs. Publish a compatibility table with actual tested OS versions and remaining optional prerequisites. Do not claim an integration passed on a physical device from a simulated test.

Project VM reuse and cold handoff remain separately tracked by PARC-65 and PARC-67. They do not block replacement of the proxy. Publishing a release, changing Tower and modifying tailnet policy are separate operations.
