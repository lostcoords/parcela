# URL and listener decisions

**Design review · 19 December 2026 · open product decision**

[Product requirements](native-ingress.md#sharing-and-identity) · [Browser contract](native-ingress-contract.md#browser-and-http-behavior) · [Name options](#name-options) · [Listener options](#listener-options) · [Proof before release](#proof-before-release)

The existing PRD gives every reservation a random hostname suffix. The cost is visible on every link. Keep this as the comparison baseline while deciding whether a trusted project's name should identify a permanent browser profile. No deployed address changes follow from this review.

## What the link opens

| Intent | Example | What handles the request |
| --- | --- | --- |
| Work on the current machine | `https://shop.localhost` | Local HTTPS listener at loopback 443. This illustrates the short-name option. |
| Open the same project on a machine with a high port | `https://shop.localhost:1443` | Same routing rules, different browser origin. This is the current default port. |
| Inspect a trusted second worktree | `https://signup-shop.localhost` | Its own endpoint and backend after selection by exact authority. |
| Visit Tower from the Mac | `https://shop.dev-a.example` | Private address of Tower's proposed embedded device on TCP 443, then browser admission. Requires preconfigured DNS and TLS. |
| Review an untrusted PR | `https://review.example.org/acme/shop/pull/42` | One trusted viewer. The path locates the review. A fresh guest renders the app after approval. |
| Operate Tower | Local dashboard on Tower | The Mac's `.localhost` resolves on the Mac. A remote dashboard needs a separately verified administrative path. |

These are deliberately readable illustrations. Substitute the effective hostname from the reservation policy. The review hostname is the **trusted viewer's** name for this installation. It does not vary by PR. Example domains are placeholders.

### A pull request has no app route

Keep the existing [repository-qualified link](../examples/pr-review/team-previews.md) implemented in [the team viewer](../src/proxy/dashboard/pulls/team.rs). Resolve the permitted slug to the pinned immutable repository ID. Respect a repository rename only after revalidating the binding. Show the current head and base before confirmation. A link to a PR may outlive a force push. An approval or guest never transfers to the new revision. A check referring to an older revision must show it as superseded.

| Format | Advantage | Cost or limit |
| --- | --- | --- |
| `review.example.org/acme/shop/pull/42` | Works across repositories. One callback, certificate, DNS entry and viewer session. No guest name allocation. | Repository names can appear in browser history. Redact access logs, set no-referrer, avoid third-party resources and authorize before disclosing any PR details. |
| `review.example.org/42` | Shortest path | Ambiguous as soon as the viewer has two repositories. Even a machine pinned to one repo can change assignments. |
| `review.example.org/shop/42` | Compact if there are many teams | Requires a permanent alias table, collision handling and alias retirement. |
| `review.example.org/r/<opaque-id>` | Does not disclose the repo slug in the path | Requires a durable lookup, expiry, revocation and stale-link UI. Possession is never authorization. |
| `42.tower.lostcoords.com` | Looks like a deployed site | PR numbers collide across repositories. Reintroduces the retired wildcard, needs host routing, complicates sign-in, shares a cookie parent with organizational sites and suggests direct app access. |
| One random hostname per launch | Can separate browser origins for a future direct-preview product | New TLS, origin, session, cleanup and trust obligations. Exposing guest HTML to the everyday browser breaks the chosen frame-only model. |

Keep the registered OAuth callback exact, for example `https://review.example.org/callback`. If the installation rotates its viewer name, updating DNS, TLS and the callback is one installation operation. A deliberately persistent viewer host reduces that work but must stay under the same trusted operator and never become an app host. The current viewer is pinned to one repository. A qualified path does not itself implement a multi-repository inbox.

### Where the app actually starts

**There are two browsers.** The developer's browser opens the viewer path. The VM's browser opens the app at its own root. No prefix is stripped. No app HTML, cookies, JavaScript or application WebSocket is proxied to the developer's browser. The path does not select an upstream server.

```mermaid
sequenceDiagram
    participant D as Mac browser
    participant V as Trusted viewer
    participant B as Guest Chromium
    participant A as Guest app
    D->>V: GET /acme/shop/pull/42
    V-->>D: Viewer shell only
    D->>V: Sign in and confirm revision
    V->>B: Start approved offline session
    B->>A: GET / on guest loopback
    A-->>B: App HTML
    B->>A: GET /assets/main.js and /api
    A-->>B: App resources
    B-->>V: Rendered frame
    V-->>D: Recheck and return pixels
    D->>V: Permitted click
    V->>B: Forward typed input event
    B->>A: Navigate to /login
```

The [viewer route](../src/proxy/dashboard/pulls/team.rs) serves the same trusted shell. The [current guest launcher](../scripts/live/review_guest.py) navigates headless Chromium to `http://127.0.0.1:32500/`. This port belongs to the guest network namespace. It is an implementation detail. The viewer draws a frame into a canvas and forwards permitted input. Do not embed the branch in an iframe, add a catch-all app path to the viewer, or make the guest port a host listener.

| Application behavior | Consequence of the guest boundary |
| --- | --- |
| Root-relative assets, same-origin `fetch('/api')`, redirects to `/login`, `Path=/` cookies and SPA routes | Resolved by guest Chromium at the application's origin. No project base path change. |
| Absolute production URLs, strict host or scheme checks, secure callbacks, remote identity providers, CDN fonts, online services | A loopback HTTP origin and offline guest may not satisfy these. Supply offline fixtures or report the incompatibility. Do not give the guest live credentials or egress. |
| HMR or application WebSockets | Only a reachable in-guest endpoint can work. The current viewer updates frames on interactions or refresh. It is not a transparent WebSocket proxy, streaming desktop or filesystem sync. |
| Bookmarks, devtools, password managers, file chooser, accessibility tree and native browser automation | The outer browser sees the viewer. Its address bar does not track the guest's internal route. Frames lose native app semantics. Treat direct browser review of trusted code as a separate workflow. |
| Directly mounting arbitrary app HTML below `/owner/repo/pull/42` | Many apps would need base-path, asset, API, redirect, cookie, router and WebSocket changes. Apps on paths also share an origin. Excluded. |
| Unique subdomain serving the untrusted app directly | Preserves app root and native browser features. Also sends untrusted code to the normal browser and changes the threat model. Excluded from PR review. |

## Name options

**Three different collisions matter.** Two people asking for `shop` at once is a registry problem. A browser returning to the same name next month is a history problem. Two independent applications sharing a parent cookie domain is a trust problem. Resolving the first one solves neither of the other two.

| Policy | First URL label | Concurrent conflict | Removal and complete reset | Cost |
| --- | --- | --- | --- | --- |
| First available, reuse freely | `shop` | Allocate `shop-2` atomically | Same name can inherit prior browser state | Low. Simple, but assignments depend on order and old bookmarks may reach the wrong app. |
| Stable account or project prefix | `alice-shop` | Avoids most cross-account races. Still needs a tie-break within the account. | Reused account, repo or alias can reclaim old state | Low to medium. Longer, leaks identities, reserves characters and couples links to a naming policy. |
| Suffix only on conflict | `shop` or `shop-2` | Good with stored assignments. Never renumber the winner. | A fresh registry sees every historic name as free | Low to medium. Strong readability, weak evidence of history. |
| Derive from path, branch or repository | `shop-<digest>` | Deterministic for identical inputs, so duplicate clones still need disambiguation | Recreated inputs recreate the name. Moves and renames can break it. | Medium. Requires canonical VCS identity and exceptions for non-VCS projects. |
| Durable ownership and retired names | `shop` | Transactional reservation, never reassign a retired origin | Safe while the historical record is intact. After complete erasure there is no proof. | High. Adds durable state, deletion policy, disaster recovery, administration and cross-machine coordination. |
| Fresh installation namespace | `shop-<installation>` | Still needs allocation and retirement within the installation | Separates resets. Deleting a workspace inside the same installation still needs history. | Medium to high. All links change together. A nested label also changes wildcard certificate requirements. |
| Stable trusted project slot, unique disposable worktrees | `shop` and `signup-shop-<id>` | Pin the primary owner. Give disposable endpoints fresh names. | Explicitly accept browser continuity when reusing a trusted slot, or rotate it when ownership is uncertain. | Medium to high. Readable callbacks but two lifecycles, policy for promotion and an operator decision after identity loss. |
| Fresh ID per endpoint reservation, current B3 | `shop-<id>` | Unique index and retry. Keep the ID through stop and restart. | A new reservation gets a fresh origin without old state | Low operational state. Long URLs, new OAuth allowlists and broken bookmarks after recreation. |

### The decision to make

**If clean reset must also mean a fresh browser identity**, retain one random suffix per endpoint. Keep a short display name, Open and Copy URL actions and machine-readable status. Do not add a second short alias as a shortcut. An old service worker can intercept that alias before a redirect reaches the edge.

**If the primary goal is `shop.localhost`**, the best alternative is a deliberately persistent trusted project slot. The slot belongs to the same app and owner across checkouts. Keep its browser data by design. A worktree, PR or different project never automatically takes over that slot. Once its identity is lost, require either a fresh generated name or an explicit acceptance that the old browser state may return. A simple conflict counter alone cannot make this decision.

These are competing product contracts. Do not add a CLI switch per project to bypass the selected contract. For now leave B3 as the release gate and test both experiences before changing it. The reviewer favors B3 under the clean-reset constraint. An operator who can accept retained state for trusted projects has a genuine reason to prefer the slot model.

### Cost of the suffix

B3 currently budgets 80 random bits. That needs **16 Base32 characters**. A full-length example is `shop-b7mt4dw6nq3p2x5k.localhost`. Eight Base32 characters give 40 bits. The ID is public and is never a password. Its purpose is to avoid accidental historical reuse when old assignments no longer exist.

| Bits | Base32 characters | Approximate chance of at least one repeated suffix over 10,000 independent allocations of the same label |
| --- | --- | --- |
| 40 | 8 | 1 in 22,000 |
| 50 | 10 | 1 in 22.5 million |
| 80 | 16 | 1 in 24 quadrillion |

The illustrative estimate is `1 − exp(−n(n−1)/(2 × 2^bits))` with uniform independent IDs. It is a stress comparison, not observed incident frequency. Active duplicates are rejected regardless of length. Shorter suffixes trade historical collision probability for typing and readability. Human word pairs have the same limitation unless the vocabulary and word count supply enough combinations.

### Minimum allocator under any policy

1. Keep the immutable owner, workspace and service identities separate from the label and revision. Reject overlapping account zones. Reserve the entire dashboard and viewer namespaces first. Never grant project configuration the power to select a user's identity, suffix or listener.
2. Allocate the final canonical hostname transactionally. Normalize ASCII case and separators. Bound [DNS labels](https://www.rfc-editor.org/rfc/rfc1035.html#section-2.3.4) to 63 bytes and the hostname to 253 printable bytes without a trailing dot. Budget room for service, suffix and collision marker before truncation. Reject invalid or ambiguous explicit names. Handle collisions after normalization, including `feature/a` versus `feature-a` and a service name that matches another project's label.
3. An idempotent retry returns the same assignment. For a readable policy an inferred conflict gets the next available ordinal atomically. For an opaque policy retry with a fresh ID. Reject a conflicting explicit claim with a remedy. Never transfer an existing claim, disclose another account's inventory or renumber existing names when the winner stops.
4. Keep stopped bookmarks, service restarts and branch renames stable. Deletion retires the origin under the chosen policy. Do not derive data ownership, database identity, Compose names or authorization from a URL.
5. Generate the exact public origin for each transport. Check redirect and OAuth allowlists, host checks, WebSocket Origin, mDNS conflicts and TLS coverage before announcing it. [Wildcard certificates match one DNS label](https://www.rfc-editor.org/rfc/rfc9525.html#section-6.3). Do not introduce nested workspace names under an existing wildcard without new coverage.

### Browser limits that survive every option

[Origins include scheme, host and port](https://www.rfc-editor.org/rfc/rfc9110.html#section-4.3.1). A different port separates origin storage and [service worker scope](https://developer.mozilla.org/en-US/docs/Web/API/Service_Worker_API), but [cookies can cross ports](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5). Replacing a CA, signing out or deleting a checkout does not erase another device's browser profile. A locally running app is trusted developer code and loopback is reachable by other OS users.

Separate trust groups by registrable domain for external sharing. `shop.davafons.lostcoords.com` and `shop.xyaman.lostcoords.com` can both receive cookies scoped to `lostcoords.com`. A random leftmost label does not repair that. A proxy can reject Domain on response cookies but cannot determine the original scope of incoming cookies or control every [script cookie write](https://developer.mozilla.org/en-US/docs/Web/API/Document/cookie). Keep control and review sites out of app zones. Preserve application login checks and pair private visitors separately.

## Listener options

**Decision for the design.** One native edge with a single persistent local HTTPS port, reserved even when all apps stop. Bind only exact addresses that the operator assigned. Start on loopback TCP 1443. An explicit machine setting can replace it with loopback TCP 443 for portless URLs. Always print the complete `https://` URL. Do not claim port 80, install redirects, take over existing proxy configuration or fall back to another port behind the operator's back.

A browser resolves [localhost names to loopback](https://www.rfc-editor.org/rfc/rfc6761.html#section-6.3). [HTTPS defaults to 443](https://www.rfc-editor.org/rfc/rfc9110.html#section-4.2.2). A different hostname on the same socket cannot pick a different process. One listener must own that socket and perform name-based routing. See [Linux IP binding](https://man7.org/linux/man-pages/man7/ip.7.html), [IPv6 sockets](https://man7.org/linux/man-pages/man7/ipv6.7.html) and [Caddy's bind directive](https://caddyserver.com/docs/caddyfile/directives/bind).

### What is running today

Read-only snapshot of 19 December 2026. Ports can change. Configuration and listener checks are separate from a browser or end-to-end availability test.

| Machine and destination | Observed owner or configured route | Consequence for Parcela |
| --- | --- | --- |
| Tower · host Tailscale IPv4, TCP 80 and 443 | Host Caddy. Its configuration includes account wildcards and an unrelated Comfy site. | Distinct address from loopback. Leave this proxy alone. |
| Tower · Tailscale Service `svc:wariwari-staging`, TCP 443 | Raw forward to host Caddy on `127.0.0.1:28443`. The infrastructure config routes `stg.wariwari.jp`, `stg.shirabe.org` and `sagyocafe-stg.lostcoords.com` there to `127.0.0.1:18080`. | Loopback 28443 is a different port. Never remove the staging Service, DNS, certificates or handlers. |
| Tower · loopback 1443 and 1480 | Current user Caddy holds both. The account bridge for xyaman is configured at 1481. No listener there at inspection. | Do not start a second instance over the existing installation. Neither loopback 443 nor 80 appeared occupied on Tower. |
| Mac · loopback 80 and 443 | `org.parcela.https` is a launchd socket job. The sockets remain reserved while its child is idle. The configured forward target is local 1443, held by user Caddy. | Direct 443 requires authorized removal of that specific old relay. Choosing 1443 also conflicts with the running user Caddy until clean replacement. |
| Mac · host Tailscale IPv4, TCP 80 and 443 | Separate listeners observed. The managed Mac Caddy job is running. Its protected site config and privileged socket ownership were not inspected. | Preserve the host service. Repeat preflight before any changes. |

```mermaid
flowchart TB
    Stage["Staging browser"] -->|"Service IP, TCP 443"| Svc["Existing Tailscale staging Service"]
    Svc -->|"Loopback 28443"| StageC["Host Caddy · staging listener"]
    StageC -->|"Loopback 18080"| Apps["Staging services"]
    Other["Existing Tower URLs"] -->|"Host tailnet IP, TCP 443"| Host["Same Caddy · main listener"]
    Host -->|"Current bridge 1480 or 1481"| User["Account Caddy today"]
    OtherLocal["Tower browser"] -->|"Loopback 1443 today"| User
```

```mermaid
flowchart TB
    Stage["Staging browser"] -->|"Existing Service TCP 443"| Caddy["Existing Caddy on loopback 28443"]
    Caddy -->|"Loopback 18080"| Apps["Staging services"]
    Other["Other Tower sites"] -->|"Host tailnet IP, TCP 443"| Host["Existing Caddy · host listener"]
    Local["Browser on Tower"] -->|"Loopback 1443 or assigned 443"| Edge["Proposed native edge"]
    Peer["Mac on tailnet"] -->|"Virtual device IP, TCP 443"| Net["Embedded private network"]
    Net -->|"Private TLS stream"| Edge
    Edge -->|"Verified app route"| Agent["Developer agent"]
    Edge -->|"Reserved viewer origin"| Review["Trusted review service"]
```

The second diagram is a target. The embedded device has a separate userspace network stack, following the [tsnet model](https://tailscale.com/docs/features/tsnet). This is not proof of a packaged Rust implementation. It does not magically provide custom DNS or wildcard certificates. DNS ownership, advertised addresses, port policy and visitor grants must still agree. Do not point a new wildcard at the old host IP. Retire only obsolete Parcela routes during a separately approved cutover. Keep unrelated sites and the host node untouched.

### Coexistence choices

| Strategy | Advantage | Cost and decision |
| --- | --- | --- |
| Exact loopback `:1443` | Free of standard web-port assumptions. Leaves 80 and 443 available even for a proxy installed later. | Port appears in URLs and callback configuration. **Default.** |
| Exact loopback `:443` | Clean HTTPS links, one machine listener for all enrolled users | Needs explicit platform socket allocation and exclusive use of that loopback port. Can prevent a later wildcard proxy from starting. **Supported when selected.** |
| Automatically grab 443 when free, else choose another | Easy first launch | Different URLs by startup order, breakage after reboot, changed origins and unpredictable callback configuration. Rejected. |
| Bind all interfaces or redirect 80/443 system-wide | Superficially convenient | Can intercept unrelated sites, break wildcard proxies and widen exposure. Rejected. |
| Put an existing reverse proxy in front of local Parcela | Could share portless hostnames on a busy address | Requires someone to own TLS, exact host dispatch, WebSocket upgrades, revocation and isolation of admin traffic. L7 forwarding can mask the visitor. No general external proxy integration in the first release. |
| Invent a second loopback IP or depend on custom DNS | Can separate some listeners | Ordinary `.localhost` resolution will not reliably choose that IP. Adds resolver configuration and still conflicts with a wildcard. Rejected. |
| Separate embedded tailnet device | Keeps private TCP 443 independent of host sockets and staging | Extra enrollment, key custody, packaging, DNS, TLS and ACL requirements. Only for remote sharing. It cannot solve a local listener conflict. |

A simple TLS tunnel from 443 to 1443 is insufficient. The native fixture uses its bound port to validate authority and WebSocket Origin. A request addressed to 443 can fail on 1443. Forwarding untrusted remote traffic to a loopback listener can also accidentally grant it local access. Never forward the local dashboard or its control path through an external proxy.

### What the installer must do

1. Inspect existing listeners and socket-activated jobs, including idle launchd and systemd sockets, both address families and wildcard bindings. Display the exact address, protocol and owner if available. Do not assume an unseen process is safe. A UDP 443 listener alone does not occupy TCP 443. Do not claim HTTP/3.
2. Preflight the actual selected socket set under the final service identity or socket manager. Reject overlapping bindings even when reuse options might allow them. Never join an unrelated reuse group. Reserve the complete set before committing. Treat inspection as a snapshot. If the bind loses a race, leave the previous policy intact.
3. Use matching IPv4 and IPv6 loopback listeners where the platform returns both for `.localhost`. Verify the advertised hostname using real browser resolution. An unmatched family owned by another proxy can send a client to the wrong site. Fail the requested assignment if the complete advertised endpoint cannot be provided. Never bind `0.0.0.0` or `[::]`.
4. If an incumbent owns loopback 443, another proxy accepts `*:443` or a dual-stack wildcard overlaps IPv4, keep it. Explain the conflict and offer an explicit choice of 1443. If 1443 is also busy, allow a single operator-selected free high port. No project-level override. If 80 is busy, do nothing. Typing a bare hostname may reach an HTTP listener there, so print and open HTTPS explicitly.
5. If another proxy is installed later, an opted-in Parcela 443 can block its wildcard bind. Move Parcela deliberately to an available high port or narrow the other proxy to its own address through its operator. Show the affected bookmarks, redirects, origin storage and callback allowlists. Never self-move during a run or take ownership of the other proxy. Recheck after reboot in both startup orders.
6. LAN is independent and off by default. Bind an explicitly permitted private address, normally on the high port. A conflict disables that publication, never local HTTPS. Withdraw mDNS and grants on interface loss. Do not use the host's LAN or Tailscale addresses as a fallback for the embedded device.

## Proof before release

**Measured.** In an isolated Linux network namespace with loopback only, five TCP bind tests used unprivileged ports 29441–29445. Binding IPv4 loopback after another specific IPv4 address succeeded. The same address, an IPv4 wildcard and an IPv6 dual-stack wildcard each prevented it. An IPv6-only wildcard allowed the IPv4 bind, but still occupied IPv6. This verifies socket behavior on this kernel, not live HTTPS, macOS parity or a 443 rollout.

**Still required.**

- Run a guest fixture with root-relative JS, a redirect to `/login`, `fetch('/api')`, a root cookie and local WebSocket. Verify guest requests start at `/` and never include the viewer prefix. Prove the Mac receives only trusted viewer assets, permitted frames and control responses. Two repositories both using PR 42 must never share authorization.
- Run two OS accounts racing for the same canonical label. Retry an operation after the reply is lost. Reopen a stopped bookmark, rename the branch, remove it, then reinstall with a populated browser profile. Inspect the actual host, cookie and worker state under the selected policy.
- Exercise both platforms with local, address-specific, wildcard, dual-stack and socket-activated incumbents. Start the other proxy first and last. Verify explicit refusal, restart stability, authority and certificate selection, and unchanged staging through an independent client. Test 80 busy with 443 free and both candidate HTTPS ports busy.
- Check that identical wildcard DNS, stale DNS, mismatched SNI, rejected browser grants and a lost embedded device cannot route to another site. Repeat on LAN and tailnet with authorized disposable fixtures. Do not infer success from host socket inventory alone.
