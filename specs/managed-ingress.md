# Managed ingress and workspace execution

Design proposal. Parcela currently manages Caddy per account. This proposal changes the installation and routing model. The [sandbox design](../examples/pr-review/sandbox-design.md) describes the existing execution experiments and their limits.

## One installation

Ship one managed Parcela installation for laptops and team hosts. Install and manage a dedicated Caddy instance as an explicit component. One administrator provisions the system service. The service and Caddy run under dedicated unprivileged identities. Developers use the same CLI and setup on both kinds of machine. Project commands still run under their owner's account or in a guest.

Start with HTTPS on loopback port 1443. Make network ingress an explicit machine setting with a listener, hostname zone, TLS policy and permitted audiences. Port 443 is available when the operator assigns it to Parcela. A conflicting listener causes setup to fail with a diagnostic. The operator or user explicitly authorizes trust installation for local HTTPS. Keep managed certificate keys with ingress and outside the execution environments.

The Linux and macOS service-manager and certificate-trust integrations need verification. They are platform implementations of the same installation. Guest execution support can vary by runner. The same CLI can select a remote Linux runner when local isolation is unavailable, while preserving the chosen isolation policy.

## Routing

```mermaid
flowchart LR
    B["Browser"] --> C["Parcela-managed Caddy"]
    C -->|"Application hostname"| R["Parcela HTTP router"]
    C -->|"Review hostname"| V["Authenticated review viewer"]
    R --> A["Account supervisor and native app"]
    R -->|"Private service channel"| G["Project VM"]
    V -->|"Frames and input"| P["Disposable PR VM with browser"]
    S["Account supervisor"] -->|"Authenticated route updates"| R
```

Caddy owns TLS, listeners and a small set of stable upstream mappings. Configure a loopback hostname zone and, when opted in, a network hostname zone. Use an account-qualified single label such as `web-checkout-alice.dev.example.com` in a shared wildcard zone. Assign names from the registry and check for collisions. Keep the dashboard and process-control interfaces on private authenticated endpoints. Give the review viewer an exact hostname and a separate network audience when needed.

Parcela's router owns changing routes. A route identifies an account, workspace, service, run generation, verified backend, audience and expiry. A local control socket authenticates the caller using operating-system peer credentials. Derive destination addresses or private channels from a supervisor's registered service. Publish after readiness and withdraw on stop, lost ownership or expiry. A duplicate claim fails without altering the active owner's entry. Apply updates atomically and bound routes, connections and request rates per account.

The allowed audience is the intersection of operator policy and an explicit run-level grant. A project manifest can describe a service and its readiness. Exposure and credentials come from the host and user. A dashboard session, app access, agent tools and PR reviewer authority each carry their own permissions.

Route updates, worktree starts, VM replacement and PR revisions cause **zero Caddy reloads**. Caddy reloads for changes to listeners, zones, TLS or static upstream mappings. A Caddy or router crash can interrupt all ingress on that machine. Supervisors continue to own their processes. Router recovery reconciles live generations and health before advertising their routes. Closing a revoked share also closes that route's existing streams. Ordinary app traffic must preserve forwarded host and scheme, streaming, WebSockets and dev-server hot reload.

Native loopback ports on a shared OS remain reachable to other local users when the application binds them directly. Keep native execution for trusted local code and trusted peers. Use a guest and a private routed channel where backend reachability is part of the isolation requirement.

## Workspace, run and review lifetimes

| Record | Owns | What happens on stop |
| --- | --- | --- |
| Workspace | Owner, repository, worktree, edits and selected data | Retained. Discard is explicit. |
| Run | Supervisor or guest, generation, services, resource budget | Processes stop and route leases expire. |
| Share | Service, run generation, audience and deadline | Withdrawn. A new run needs a new grant. |
| Agent session | Scoped tools and the active writer assignment | Revoke tools and release the writer after stopping the session's jobs. |
| Review session | Repository, PR, approved head, reviewer, VM and deadline | Terminate the session and discard its guest state. |

Keep `parcela.yaml` in charge of setup, commands and project data policy. A trusted task can use a native worktree or a project VM. Reuse a VM only when the owner, repository, image, network policy and credential scope match and its worktrees are allowed to access each other's state. Keep GitHub, model and publishing credentials outside guests. With agent handoff, retain the worktree, pending diff, selected test data and test results. Restore with a fresh run before considering memory snapshots. Set idle timeouts and quotas independently of the workspace retention policy.

An incoming PR gets a fresh offline guest with disposable fixtures. Keep the existing approval and exact-revision checks. Serve one bookmarked viewer URL per repository and PR. A viewer session is pinned to the approved head and current run. New heads, approval revocation and access revocation terminate the affected session. Keep the browser with the app inside the guest and expose frames and input through the viewer. GitHub reporting stays optional and uses the host-side Checks integration. If direct PR HTTP becomes a requirement, evaluate it separately with an isolated site and browser policy before serving guest HTML to the reviewer.

## Ideas to adopt

| Project | Apply to Parcela |
| --- | --- |
| [Kubernetes Gateway API](https://gateway-api.sigs.k8s.io/guides/user-guides/multiple-ns/) | One shared listener, with users able to request routes only inside policy and ownership boundaries. Keep the model small enough for one machine. |
| [Coder](https://coder.com/docs/admin/networking/port-forwarding) and [GitHub Codespaces](https://docs.github.com/en/codespaces/managing-codespaces-for-your-organization/restricting-the-visibility-of-forwarded-ports) | Owner-only app access by default and a policy ceiling on sharing. An authenticated app link grants app access independently of other workspace permissions. |
| [Conductor](https://www.conductor.build/docs/concepts/git-worktrees) | Keep one worktree per independently editable task and attach the diff, PR and archival history to its workspace. Treat worktrees as development organization. |
| [Docker Sandboxes](https://docs.docker.com/sandboxes/security/isolation/) | Make file, network and credential access explicit. Give isolated jobs private clones or verified inputs. Keep the host checkout and container daemon outside the guest. |
| [Daytona](https://www.daytona.com/docs/lifecycle) and [E2B](https://docs.e2b.dev/sandbox/persistence) | Give compute and retained state distinct lifecycles. Start with disk retention and cold resume. Memory resume increases the amount of state, including loaded credentials, that has to be protected. |
| [Vercel](https://vercel.com/docs/deployments/generated-urls) | Give people a stable bookmark and let them see the immutable revision it currently represents. Bind authorization to that revision and run. |

## Migration and acceptance

1. Move native routes behind the shared router. Adapt the existing registry and route leases first. Preserve per-account project and runtime data. Keep the default local port. Preserve existing local names where unambiguous and account-qualify collisions. When users move from per-account CAs to the managed CA, require explicit trust setup. Migrate the listener without taking over occupied ports. Retire the per-account Caddy and local port relay after the replacement is verified.
2. Put the existing team viewer on the exact review hostname. Exercise repository authorization, observer permissions, invalidation on push or revocation, and absence of guest HTTP ingress. Treat LAN and tailnet delivery as explicit listener or network policy choices attached to the same route model. Verify current sharing workflows before removing an existing transport path.
3. Attach trusted project VMs through the same service registry. Implement cold handoff before introducing VM reuse across eligible worktrees. Verify quotas and cold-start behavior with representative JS and Rails projects and two competing accounts.

The first release gate is two OS users with active HTTPS and WebSockets. While Bob is connected, Alice starts, stops and restarts worktrees, attempts a conflicting name and loses her supervisor. Bob's requests and existing connection keep working, Alice's stale routes disappear, and Caddy records zero reloads. Restart ingress separately and verify that healthy apps return without restarting their processes. Run the installation, upgrade and rollback checks on both supported host platforms. Existing synthetic guest-channel checks do not verify this production routing path.
