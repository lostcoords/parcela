# Sandboxes for worktrees, agents and PR review

Design proposal · 17 December 2026

A developer should be able to ask an agent to fix checkout, inspect its preview, close the laptop and give a second agent the same task tomorrow. The branch, pending edits, test data and review history should survive. A running VM need not survive.

**Current support.** Parcela runs trusted local commands and serves worktrees today. The GitHub inbox reads metadata by default. A separate [offline screenshot and interactive review option](README.md#build-a-private-review-image) runs a pinned, approved revision after local confirmation. [The VM check](README.md#exercise-a-disposable-preview) boots a synthetic fixture and checks it from inside the guest. The synthetic check cannot authorize an incoming PR. The [private guest channel](route.md) and [cold handoff](handoff.md) are tested experiments with synthetic identities. Production routing, disk retention and scheduling are proposals.

## Choose where work runs

Use a worktree for each independently editable task. Use a VM for code that can safely share all its data and privileges. A project is a useful default grouping within one account. Project identity alone cannot decide placement.

| Work | Placement | What can be shared |
| --- | --- | --- |
| Trusted local development | Existing native Parcela by default | The developer's usual tools and permissions |
| Same owner, approved project, compatible toolchain and identical permissions | One project VM with multiple worktrees | OS, dependencies, database engine, resources and Git objects |
| Two agents implementing different features under the same policy | Separate worktrees in that VM | Shared VM only if either agent may read or modify the other's work |
| Two agents taking turns on one feature | One worktree with a single active writer | Edits and selected test data survive the handoff |
| Another OS account, incompatible permissions or a secret-bearing job | A separate VM or a different trusted runner | Only verified read-only base images |
| Incoming PR, including one from an agent | Fresh VM for the approved commit and policy | Disposable fixtures only. No other checkout in the VM |
| A second reviewer | An authenticated view of the existing approved preview, subject to policy | No shell, agent tools or implicit rights to other routes |

[Git worktrees](https://git-scm.com/docs/git-worktree) share repository metadata. Files, processes, sockets and credentials can also be reachable across worktrees in a VM. A writer lock coordinates cooperative agents. It cannot contain hostile code. A private preview URL limits who can reach a page. Anyone reaching the app can perform whatever writes the app permits.

For project reuse, match the authenticated owner, immutable repository identity, approved toolchain image, outbound network policy, available credentials and trust decision. A change in any of those requires a fresh placement decision. Untrusted work cannot upgrade its own permissions or request a trusted VM via a manifest. Never turn a PR VM into a trusted project VM.

## Keep the task when compute stops

A task records its owner, source revision, worktree ID, retained volume, pending diff, test results and active writer. A run records the executing guest, worktree, generation, budget, endpoints and expiry. A route attaches to one service of one live generation. An agent session has revocable tools for one task.

1. A trusted controller fetches reviewed Git objects. Checkout, hooks, package installation and compilation happen in the guest. Keep GitHub, SSH, model provider and publishing credentials outside.
2. A writer gets a short-lived assignment. Give the agent tools that operate in the guest, with no host shell, file browser or unrelated MCP connections. Keep model calls outside the guest. Treat output, web pages and project instructions as untrusted input. Budget model spend independently.
3. The developer opens the preview and requests a change. Save the pending diff, including new files, plus test output. Revoke the first writer, close its shell and background jobs, then allow the next agent to resume. A competing writer gets a separate worktree or waits.
4. Stop just the inactive worktree's services. A live review or build may keep another worktree active. Shut down the VM when all its worktrees are idle. Retain the private project disk under a visible quota and retention policy. Reattach it only under the same policy. Distinguish **stop** from **discard** and warn before deleting unsaved edits.
5. On resume, boot a verified image, validate the disk's owner and policy, reconcile worktree state, and issue fresh credentials and routes. Publish through a separate, user-approved action targeting the reviewed branch or patch.

For a PR, require a fresh human approval bound to repository, author, base and head commits, policy, image and expiry. A changed head or revoked permission withdraws the route. If the reviewer asks for edits, create a separate untrusted candidate from the pinned revision. Keep the original diff reviewable. Export the candidate patch through a size-limited broker for human review. Never apply or run it on the host automatically. Destroy the PR guest and writable disk at the deadline. Keeping an agent's patch across expiry must be explicit.

## Route by environment and service

Use one host gateway and one authenticated guest channel per VM. Leave public DNS and TLS with the operator's front proxy. Each guest can run its own Parcela supervisor and bind the same internal ports as other guests. Avoid opening a host port for every app, database or VM.

```mermaid
flowchart LR
  Dev["Developer browser"] -->|"HTTPS 443"| Edge["Tower Caddy"]
  Edge -->|"*.alice.example.com"| Alice["Alice's proxy on 127.0.0.1 port 1480"]
  Edge -->|"*.bob.example.com"| Bob["Bob's proxy on 127.0.0.1 port 1481"]
  Alice -->|"Private channel A"| A
  Bob -->|"Private channel B"| B
  subgraph VM1["Alice's shop VM"]
    A["Guest bridge"] -->|"gallery / web"| G["127.0.0.1 port 21001"]
    A -->|"checkout / web"| C["127.0.0.1 port 21002"]
    G --> GA[("gallery database")]
    C --> CA[("checkout database")]
  end
  subgraph VM2["Bob's shop VM"]
    B["Guest bridge"] -->|"gallery / web"| BG["127.0.0.1 port 21001"]
  end
  Reviewer["Isolated browser"] -->|"Separate site, HTTPS 443"| Auth["Reviewer authentication"]
  Auth -->|"Exact host and live grant"| Gate["Preview gateway"]
  Gate -->|"Private channel C"| PR["PR 42 VM, one allowed web service"]
```

All ports and names in this diagram are illustrative. Each account wildcard needs its own DNS record, certificate coverage and loopback destination. The [team review proposal](team-previews.md) uses one trusted viewer origin for guest frames. The examples below use reserved domains.

| Browser host | Controller-owned lookup | Guest destination |
| --- | --- | --- |
| `gallery-shop.alice.example.com` | Alice, gallery worktree, current run, web | Channel A, port 21001 |
| `checkout-shop.alice.example.com` | Alice, checkout worktree, current run, web | Channel A, port 21002 |
| `gallery-shop.bob.example.com` | Bob, gallery worktree, current run, web | Channel B, port 21001 |
| `r7k2.preview.example.net` | Authenticated reviewer, approved PR, exact generation, web | Channel C, approved port only |

The zone selects an account. It confers no access. Use private account-owned sockets or verify the account listener's ownership before dispatch. A free TCP port on a shared host can be claimed by another user. Never use one account as fallback for an unknown name. Reserve all service names together, reject explicit collisions, and apply Parcela's suffix policy to inferred names. Preserve the task's ordinary URL when its VM changes. Give each new PR generation a fresh origin.

Begin with no guest network adapter and a host-initiated channel to a fixed guest service. Use a private QEMU virtio-serial socket or [Firecracker vsock](https://github.com/firecracker-microvm/firecracker/blob/main/docs/vsock.md) with a minimal HTTP bridge. The controller authorizes destinations and verifies readiness. Guests cannot claim another guest's routes or request arbitrary host connections. Handle WebSocket upgrades, streaming responses, backpressure and request limits. Reject unknown hosts, expire leases on lost heartbeats and actively close open streams when access expires.

Use a different registrable domain for untrusted previews. Authenticate before proxying and strip gateway credentials. Disable the injected widget, dashboard, shared cookies, host defaults and direct forwarding of arbitrary ports. Serve only to the assigned reviewer. HTML still executes in the browser. Use an isolated browser profile with network restrictions against local services or a remote browser in a separate sandbox. A separate hostname alone cannot prevent requests to a developer's machine.

## Which backend fits Tower?

**Start with QEMU and KVM.** Tower has an x86-64 CPU, accessible KVM and an existing QEMU proof. A production installer still needs a supported QEMU package and signed, versioned images. Use an unprivileged process, a restricted device set, host-side quotas, a maintained kernel and an external watchdog. Require a [supported accelerated configuration](https://www.qemu.org/docs/master/system/security.html). Refuse untrusted execution when acceleration is unavailable. Do not fall back to native commands or software emulation.

**Benchmark Firecracker second.** [Firecracker](https://firecracker-microvm.github.io/) is a Rust virtual machine monitor that uses Linux KVM and a small device model. It replaces the QEMU process. It can reduce startup and VM overhead. Rails, the database, dependency builds and browser tests still consume memory. It requires a suitable guest kernel and root disk, a working communication channel and [host hardening](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md). Compare it with [QEMU's microvm machine](https://www.qemu.org/docs/master/system/i386/microvm.html) using the same workload before maintaining two implementations.

Use verified immutable images with per-VM writable layers, such as [QEMU backing files](https://www.qemu.org/docs/master/system/images.html). Stopping a VM and retaining scoped disk state keeps handoff simple. Cloning running memory risks carrying credentials, process state and old connections. Never distribute snapshots from a running developer VM as a shared base.

### Capacity estimate for both Tower users together

Observed during this review on a Ryzen 7 5800X with eight physical cores and 16 hardware threads. The machine reported 31.3 GiB RAM, around 20–21 GiB available and 293 GiB free disk. These are transient measurements. The synthetic test ran one guest with 3 GiB and one vCPU. It did not measure concurrency.

Keep at least 6 GiB of currently available memory for host activity. Start with an aggregate guest allowance of 14 GiB including a provisional 0.5 GiB host overhead per guest. Recalculate against host pressure and outstanding guest commitments before admitting a run. Do not count swap as capacity or double-count a running VM's resident memory.

| Example | Guest RAM | vCPUs | Memory estimate if all guests are this size |
| --- | ---: | ---: | ---: |
| Small web preview | 2 GiB | 1 | 5 VMs |
| Web app, worker and database | 4 GiB | 2 | 3 VMs |
| Shared project or large build | 6 GiB | 2 | 2 VMs |

Two 4 GiB project VMs, one per account, plus a 4 GiB PR VM cost an estimated 13.5 GiB. A second PR would wait or replace an idle VM. A worktree is cheap on disk relative to a complete copy of the machine, but each running service graph adds memory and CPU load. A two-worktree Rails build might exceed a single 4 GiB guest. No fixed number of worktrees per VM is guaranteed.

Schedule across accounts with a shared budget and fair queue. Start with two concurrent builds total. Do not evict an active review or silently discard edits. Cap CPU, memory, swap, disk growth, logs, process count, run time and guest lifetime. Tower's user service reports CPU, memory and PID controllers. [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) I/O controls require separate delegation here. Guest processes also need guest-side limits.

In the [small static-site experiment](capacity.md), four worktrees in one 3 GiB VM reached verified HTTPS in 4.32 seconds. Two trees in one guest used about half the host RSS of two guests. A separate stress test writes to SQLite while rebuilding JS and CSS with esbuild. Measure Rails with PostgreSQL and jobs, a JavaScript dev server with HMR and a dependency rebuild before choosing a production budget. Record cold and warm time to HTTP readiness, peak host memory per VM, peak guest memory per service, swap, CPU pressure, disk growth and p95 HTTP latency. Repeat with two accounts competing. Queue before the host starts thrashing.

## Compatibility and failure cases

| Area | What to prove |
| --- | --- |
| OS and CPU | Build x86-64 and arm64 images separately. Native gems, Node modules and browser binaries must match the guest. Validate Linux runners first. Mac and Windows clients can use a remote runner. [QEMU HVF and WHPX](https://www.qemu.org/docs/master/system/introduction.html) are separate ports to qualify. Nested VMs and CI often lack hardware acceleration. |
| Source and tools | Isolate Git hooks, submodules, LFS, symlinks, filters, file watchers and case-sensitive paths. Recreate jj workspaces inside the guest. A copied linked worktree can point outside itself. Never mount the host repository. |
| Packages | Start offline with prebuilt dependencies. Proxy approved registries separately, restrict redirects and destinations, and scope private package credentials outside the VM. Separate writable caches by trust level and image version. |
| Containers | Supply an in-guest engine only for recipes that need it. Never mount the host Docker socket. Give Compose a [unique project name](https://docs.docker.com/compose/how-tos/project-name/) and check fixed ports, named volumes, bind paths and external networks. Privileged containers can affect their VM siblings. |
| Data | In a trusted project VM, prefer one PostgreSQL service with per-worktree databases and roles. Scope Redis keys, queues, object storage, mail and background workers. Use disposable local fixtures for untrusted VMs. A database role cannot isolate arbitrary code with control of the guest. |
| Web apps | Test HMR, WebSockets, server-sent events, forwarded host and scheme, redirects, OAuth callbacks, cookies, CSRF and multi-service API URLs. Use a distinct approved endpoint for each required service. Keep wildcard tenant routing off initially. |
| Recovery | Test stale approvals, simultaneous checkout creation, revoked sessions, pushes during review, disk exhaustion, VM or controller crash and host reboot. Withdraw routes first, reconcile owned guests and volumes before admitting new jobs, and prove unrelated environments survive. |

## Comparable tools

| Product | Useful precedent for Parcela |
| --- | --- |
| [Conductor](https://www.conductor.build/docs/concepts/git-worktrees) | Use a separate Git worktree per agent task for easy parallel edits. |
| [Docker Sandboxes](https://docs.docker.com/ai/sandboxes/workflows/git/) | Closest match. Multiple worktrees in one project VM share services. Use clone or mountless mode. Its [Linux installer](https://docs.docker.com/ai/sandboxes/install/) lists Ubuntu 24.04+, so Arch-based Tower is outside the stated Linux target. |
| [Coder Agents](https://coder.com/docs/coder-agents/architecture) | Run model orchestration outside the workspace and give the agent scoped tools. |
| [GitHub Codespaces](https://docs.github.com/en/codespaces/reference/security-in-github-codespaces) | Private forwarded ports require authentication. Keep the gateway separate from the app. |
| [Vercel Sandbox](https://vercel.com/kb/guide/vercel-sandbox-duration-and-persistence) | Choose the session deadline independently of retained task state. |
| [Daytona](https://www.daytona.io/docs/en/persistence/) and [E2B](https://e2b.dev/docs/sandbox/persistence) | Compare disk retention with pausing a live process. Define what survives and when it is removed before enabling handoff. |

These comparisons use vendor documentation. No third-party sandbox product was installed or benchmarked for this review.

## Choosing a network identity

Use the existing wildcard for regular trusted work. A worktree changes the leftmost label. Moving a project between a host and VM changes the upstream address only. Keep credentials and routes outside guests. The front proxy should authenticate reviewers for untrusted previews on a separate site and route only to an approved live generation.

[Rex remote access](https://www.superlogical.com/rex/docs/linux/remote-access) offers a separate Tailscale device and application-level owner checks. Its [login server](https://www.superlogical.com/rex/docs/linux/login-server) is an OS-level gateway. These solve different problems. Parcela can select an existing per-user Tailscale daemon without adding a privileged login service. It has no automatic enrollment or owner check. [Serve identity headers](https://tailscale.com/docs/features/tailscale-serve) can be absent for tagged devices. Never trust identity headers on a general loopback listener.

One personal node can be reused for trusted services. [MagicDNS](https://tailscale.com/docs/reference/dns-in-tailscale) does not mint a hostname per worktree on that node. Different ports on one hostname [share cookies](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5), and path prefixes can break redirects, assets and hot reload. Keep distinct wildcard names for everyday development. Avoid naming ephemeral nodes after sensitive PRs because [certificate names are public](https://tailscale.com/docs/how-to/set-up-https-certificates).

A future optional [tsnet](https://tailscale.com/docs/features/tsnet) helper could own the per-account node when the user explicitly requests enrollment, with private persistent state, clear revocation and a verified owner policy. [Tailscale Services](https://tailscale.com/docs/features/tailscale-services) require managed host tags and approval. Reserve them for stable shared endpoints. Neither option isolates a guest or replaces reviewer authentication.
