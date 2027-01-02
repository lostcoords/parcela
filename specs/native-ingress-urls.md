# URL and listener decisions

**Product decision · 19 December 2026 · approved replacement design**

[Product requirements](native-ingress.md#sharing-and-identity) · [Browser contract](native-ingress-contract.md#browser-and-http-behavior) · [Name decision](#the-name-decision) · [Listener options](#listener-options) · [Proof before release](#proof-before-release)

## What the link opens

| Intent | Example | What handles the request |
| --- | --- | --- |
| Work locally on the default port | `https://shop-k4h7nv2q5z.localhost:1443` | One HTTPS listener bound to loopback. |
| Use the selected portless configuration | `https://shop-k4h7nv2q5z.localhost` | Same naming policy on loopback 443. Changing ports changes origin storage. |
| Inspect a second trusted checkout | `https://signup-shop-p3v6wc4m7h.localhost` | Its own service reservation. |
| Share a trusted app without a domain | `https://app-k4h7nv2q5z.tail1234.ts.net/` | Approved Tailscale Service on TCP 443 and app pairing. |
| Visit Tower from the Mac | `https://shop-k4h7nv2q5z.dev-a.example` | The private device on TCP 443 and app pairing. |
| Inspect PR 42 before launch | `https://review.example.org/acme/shop/pull/42` | Trusted sign-in, review and launch page. Stable across commits and launches. |
| Use the approved PR app | `https://shop-pr42-b7mt4dw6nq3p2x5k.preview.example/` | Fresh private origin for one launch. The app receives `/` and serves normal web responses. |
| Manage headless Tower | `https://parcela-b3k7y6rw2tx4p5vd.tail1234.ts.net/` | Pair the Mac once through `parcela ui` in a trusted Tower terminal. Use the bookmarked address in Brave thereafter. The Mac's `.localhost` still belongs to the Mac. |

Example domains are placeholders. The preview wildcard points to the same private device as the review control site, with different hostnames, certificates and authorization. Never route a preview under a developer's personal or organizational login domain. A PR run belongs to the review service.

### Two links, one ordinary browser

Keep a repository-qualified link in GitHub. Resolve the permitted slug to its pinned repository ID. Recheck a renamed repository, the current base and head before any action. An old check must mark stale revisions as superseded. Opening a link never executes the branch.

| Choice | Benefit | Decision |
| --- | --- | --- |
| Control path `/<owner>/<repo>/pull/42` | Stable check link and OAuth callback, unambiguous across repositories | Keep. Redact repository paths in access logs. No guest bytes at this origin. |
| `42.tower.lostcoords.com` | Short and looks deployable | Reject. Repositories repeat PR numbers. Reruns would share prior browser state. It also uses the organization's cookie parent. |
| `shop-pr42.preview.example` | Recognizable and rooted at `/` | Reject. A new push would inherit the same URL and browser state. |
| New app subdomain per launch | Preserves the real app root and browser features | Select. Pay the DNS and TLS cost once for the wildcard and the URL length cost once per launch. |
| Share a guest desktop or send captured frames | Keeps PR scripts off the reviewer device | Existing experiment only. Loses native browser behavior. Do not offer it as a second mode in this release. |

### Where the app actually starts

**Target.** Brave runs the frontend on the Mac. The VM runs the branch's build, HTTP server and disposable dependencies. The host resolves an approved hostname to a launch ID and its private channel. A small guest launcher forwards that channel to one fixed app listener. The application owns all routing below `/`. Multiple internal services are fine. Each launch has one source tree and one external entry point. The reviewer has no direct network, filesystem or terminal access to the guest.

```mermaid
sequenceDiagram
    participant D as Brave on Mac
    participant C as Review control
    participant E as Private edge
    participant A as App in VM
    D->>C: GET /acme/shop/pull/42
    C-->>D: Trusted review page
    D->>C: Approve launch and browser use
    C->>A: Broker starts disposable VM
    C-->>D: Open fresh preview host
    D->>E: Redeem one-use grant
    D->>E: GET / on preview host
    E->>A: GET / via private stream
    A-->>E: HTML and app headers
    E-->>D: App response
    D->>E: GET /assets/main.js and /api
    E->>A: Preserve paths
    A-->>E: App resources
    E-->>D: HTTPS responses
```

The [direct guest channel](native-review-channel.md) runs in isolation for verification. It does not enable guest traffic on Tower.

| App behavior | Requirement or limit |
| --- | --- |
| Absolute paths, `fetch('/api')`, forms, root cookies, assets, redirects and SPA navigation | Preserve the exact public HTTPS origin and the path. No rewriting into a PR subdirectory, iframe or secondary browser. |
| WebSockets and SSE | Validate public authority and Origin. Keep bidirectional streams until withdrawal. No blanket guarantee for HMR servers that advertise another host or port. |
| Separate API host, data stores or dependent services | Seed only approved synthetic data inside the guest. Expose one root. Keep extra ports private. A project must serve its dependencies through that origin or adapt its recipe. |
| External APIs, OAuth and callbacks | Guest code has no outbound network. Browser code can still reach other sites. Do not send personal credentials or real data. Live provider sign-in and production callback allowlists are outside v1. |
| Access after stop | Withdraw the hostname and grant, close streams and destroy guest state. Already received JavaScript, storage, downloads and screenshots cannot be recalled. |
| Untrusted frontend | Decline launch unless the revision is acceptable for execution in the reviewer's browser. A VM is not a confidentiality boundary for files the app can return to the browser. |

**Choice of execution unit.** [GitLab review apps](https://docs.gitlab.com/ci/review_apps/) illustrate temporary environments associated with a code change. Parcela uses the PR as the durable locator and one approved launch as the resource boundary. A VM shared between unrelated PRs could retain processes, stale builds, mutated data or access to a sibling worktree. A VM per HTTP request wastes startup time and loses state. A fresh VM per launch keeps state across refreshes and ends it when review ends.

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
| Fresh ID per endpoint reservation, selected | `shop-<id>` | Unique index and retry. Keep the ID through stop and restart. | A new reservation gets a fresh origin without old state | Low operational state. Long URLs, new OAuth allowlists and broken bookmarks after recreation. |

### The name decision

**Keep the readable part. Do not recycle the browser identity.** Use `shop` or `signup-shop` in the CLI and dashboard. Show the full address next to **Open** and **Copy URL**. The edge uses a random suffix for every new reservation. A trusted app keeps that URL across stops, reboots, restarts and branch renames. The old data is expected when it is still the same workspace. A different checkout, deleted and recreated workspace, clean installation or new PR launch gets a new name. The part before the suffix is also a short name. `shop.localhost` redirects to the full local address, and in private domain mode `shop.<zone>` redirects to the live share. The oldest live reservation with that name keeps it, across the computer on loopback and within one account in its zone. Later ones only have their full address. An operator alias for an exact hostname comes first. `parcela` always means the dashboard. A short name only redirects GET and HEAD requests. It never serves app bytes or gives a browser an app grant. Use a fresh short name if it has served application content.

**How a new local URL gets its name.** The main checkout uses the project name.
For a linked checkout, Parcela applies the same rule to a directory label
and a name you choose with `parcela create`.

| Project | Checkout label | First part of the URL |
| --- | --- | --- |
| `shop` | `shop` or `shop-docs` | `shop` |
| `shop` | `signup` or `signup-shop` | `signup-shop` |
| `pet-shop` | `pet-shopping` | `pet-shopping-pet-shop` |

Use the project alone when the label matches it or starts with it followed
by a hyphen. Otherwise keep a label ending in `-<project>` or add that
ending once.

For project `shop`, `parcela create docs` gives you `docs-shop` in the URL.
With `parcela create shop-docs`, you see `shop-docs` in the dashboard and
`shop` in the URL. Other HTTP services keep their own prefixes, such as
`api-`. Existing reservations keep their exact addresses.

**Observed failure.** Two synthetic apps used the same fresh Chromium 156 profile. App A wrote a Secure host-only cookie, a localStorage sort preference, a Cache Storage label and a service worker that supplied a banner. The browser and HTTPS server both stopped. App B started with no worker and its own defaults. All network responses used `Cache-Control: no-store`.

| First visit to B | Cookie theme | Sort order | Cached label | Banner | Old worker controlled page |
| --- | --- | --- | --- | --- | --- |
| Same hostname and port | Dark from A | Oldest from A | A | A | Yes |
| Same hostname, different port | Dark from A | Recent | B | B | No |
| Fresh hostname, original port | Light | Recent | B | B | No |

Run `node scripts/check-origin-reuse.cjs` with the docs Playwright package, its Chromium browser and OpenSSL. The test limits trust to a disposable certificate key in the test browser. It uses test ports 32471–32472, cleans its temporary profile and never changes the OS trust store. These observations cover first visits in Chromium. They do not establish all browsers' behavior, a real Parcela upgrade, expiry of stale workers, or isolation of parent-domain cookies.

An app can still have stale state after changing code inside **one existing workspace**. That is the same app identity. Offer a clear explanation of site data when diagnosing surprising behavior and use a new workspace for an independent comparison. Never erase browser data from the proxy.

### Cost of the suffix

Use 10 lowercase Base32 characters for trusted apps (50 random bits) and 16 for preview launches and dashboard origins (80 bits). Use one fixed alphabet, `abcdefghijklmnopqrstuvwxyz234567`, with independent uniform draws. Do not add a second numeric suffix. A trusted app keeps this assignment across ordinary restarts. Preview churn and the dashboard's control privileges warrant the longer form. Never use the public name as a credential.

**Why ten?** Choose a design target below a one-in-ten-million chance of any repeat among 10,000 allocations sharing the same prefix and domain, even with no saved history. Ten is the shortest whole Base32 length that meets this target. The target is a design choice. Active conflicts are prevented by the registry. Historical risk matters after a reset or on independent machines that cannot see each other's reservations.

| Bits | Base32 characters | Approximate chance of at least one repeated suffix over 10,000 independent allocations of the same label |
| --- | --- | --- |
| 40 | 8 | 1 in 22,000 |
| 45 | 9 | About 1 in 704,000 |
| 50 | 10 | 1 in 22.5 million |
| 60 | 12 | About 1 in 23 billion |
| 80 | 16 | 1 in 24 quadrillion |

The illustrative estimate is `1 − exp(−n(n−1)/(2 × 2^bits))` with uniform independent IDs. It is a stress comparison, not observed incident frequency. Active duplicates are rejected regardless of length. Shorter suffixes trade historical collision probability for typing and readability. Human word pairs have the same limitation unless the vocabulary and word count supply enough combinations.

### Local dashboard shortcut

The edge reserves `parcela.localhost` only for navigation. A separate issuer signs this fixed name for the current installation ID. No workspace or account can claim it. Destination URLs come from live dashboard leases on the primary listener. The shortcut uses an explicit fragment in redirects so a browser cannot carry a login fragment across the redirect.

Choose automatically only with one enabled enrollment. With several, ask for the account alias without publishing a directory. A host-only preference remembers the installation and enrollment. It grants no authority and cannot silently follow a recycled alias. A missing or expired lease never selects a different account. The shortcut offers no control API. The one-use link, Strict session cookie and all control operations stay on the account-specific origin.

### Minimum allocator under any policy

1. Keep the immutable owner, workspace and service identities separate from the label and revision. Reject overlapping account zones. Reserve the dashboard, control site and preview wildcard first. Never grant project configuration the power to select a user's identity, suffix or listener.
2. Allocate the final canonical hostname transactionally. Normalize ASCII case and separators. Bound [DNS labels](https://www.rfc-editor.org/rfc/rfc1035.html#section-2.3.4) to 63 bytes and the hostname to 253 printable bytes without a trailing dot. Budget room for service and the entire suffix before truncating the readable label. Reject invalid or ambiguous explicit names. Handle collisions after normalization, including `feature/a` versus `feature-a` and a service name that matches another project's label.
3. An idempotent retry returns the same assignment. A unique index guards the final hostname, including stopped and retired entries. On a race, retry the insert with fresh randomness before returning a URL. Bound retries and report exhaustion without touching an existing claim. Only the new allocation may retry. If a published name conflicts outside the registry, stop that publication and report the conflict. When display names repeat, show repository and checkout context for selection. Reject a conflicting explicit claim with a remedy. Never transfer an existing claim, disclose another account's inventory or renumber existing names when the winner stops.
4. Keep stopped bookmarks, service restarts and branch renames stable. Deletion retires the origin under the chosen policy. Do not derive data ownership, database identity, Compose names or authorization from a URL.
5. Generate the exact public origin for each transport. Check redirect and OAuth allowlists, host checks, WebSocket Origin, mDNS conflicts and TLS coverage before announcing it. [Wildcard certificates match one DNS label](https://www.rfc-editor.org/rfc/rfc9525.html#section-6.3). Do not introduce nested workspace names under an existing wildcard without new coverage.

### Browser limits that survive every option

[Origins include scheme, host and port](https://www.rfc-editor.org/rfc/rfc9110.html#section-4.3.1). A different port separates origin storage and [service worker scope](https://developer.mozilla.org/en-US/docs/Web/API/Service_Worker_API), but [cookies can cross ports](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5). Replacing a CA, signing out or deleting a checkout does not erase another device's browser profile. A locally running app is trusted developer code and loopback is reachable by other OS users.

Separate trust groups by registrable domain for external sharing. `shop.davafons.lostcoords.com` and `shop.xyaman.lostcoords.com` can both receive cookies scoped to `lostcoords.com`. A random leftmost label does not repair that. A proxy can reject Domain on response cookies but cannot determine the original scope of incoming cookies or control every [script cookie write](https://developer.mozilla.org/en-US/docs/Web/API/Document/cookie). Keep review controls, dashboards and trusted app sites separate from preview zones. Assume all sibling preview hosts on one registrable domain share a site. Use one zone per mutually trusted group and provide only synthetic, disposable data. Preserve application login checks and pair private visitors separately.

## Tailnet naming

**One device, two naming policies.** Choose once per installation. The network path ends at the same Parcela edge. Local and LAN users never provision a tailnet. The left and right paths below are alternatives.

```mermaid
flowchart TB
    Mac["Authorized browser"] -->|"Without a domain"| TS["MagicDNS Service name"]
    Mac -->|"With a domain"| Zone["Wildcard DNS record"]
    TS -->|"Service virtual IP, TCP 443"| Device["One embedded Parcela device"]
    Zone -->|"Device IP, TCP 443"| Device
    Device -->|"Peer and exact TLS name"| Edge["Parcela edge"]
    Edge -->|"Paired browser and active grant"| Work["Owner agent and app"]
```

[MagicDNS](https://tailscale.com/docs/reference/dns-in-tailscale) assigns names to devices. It does not accept arbitrary records below a device name. Reserve the node's own FQDN for the [headless dashboard](native-ingress.md#headless-tower-from-a-mac), the one stable control surface. It cannot safely rotate through projects. [Cookies cross ports](https://www.rfc-editor.org/rfc/rfc6265.html#section-8.5), paths share browser storage and path prefixes break applications expecting `/`. Avoid every workaround that turns one device hostname into several app identities.

**No domain.** [Tailscale Services](https://tailscale.com/docs/features/tailscale-services) supply individual names and virtual IPs. The [embedded host example](https://tailscale.com/docs/features/tsnet/how-to/register-service) uses a tagged node and HTTPS. Use one definition per explicitly shared web endpoint. A checkout with an internal database, a worker and one shared web app needs just one definition. Another shared worktree needs another. A tailnet administrator may have to approve each host. No API token for tailnet administration is part of the product.

[HTTPS names are public in certificate logs](https://tailscale.com/docs/how-to/set-up-https-certificates). Show the proposed opaque label and tailnet suffix before enrollment or issuance. Keep repository names, usernames, branch titles and PR numbers out of those labels. Network access remains private. Treat ordinary sibling names under one tailnet as a shared cookie site per the [public suffix list](https://publicsuffix.org/list/public_suffix_list.dat). Only use this mode for mutually trusted applications and users.

**Custom domain.** Assign wildcard DNS and certificate coverage to the embedded IP once. Use readable project and branch labels. Private DNS is fine if authorized devices can resolve it and trust the chain. One address and port give one network audience, so the edge must still authorize each app. Use this policy for high churn. Use dedicated, unrelated control and preview sites for direct PR reviews. Group only mutually trusted browser code under a given preview site.

## Listener options

**Decision for the design.** One native edge with a persistent primary HTTPS port, reserved even when all apps stop. Bind only exact addresses that the operator assigned. Start on loopback TCP 1443. An explicit machine setting can replace it with loopback TCP 443, or add 443 beside it, for portless URLs. Always print the complete `https://` URL. Do not claim port 80, install redirects, take over existing proxy configuration or fall back to another port behind the operator's back.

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
    Edge -->|"Device FQDN and approved browser"| Panel["Private Tower dashboard"]
    Edge -->|"Verified app route"| Agent["Developer agent"]
    Edge -->|"Review control host"| Review["Trusted review service"]
    Edge -->|"Fresh preview host"| App["App inside PR guest"]
```

The second diagram shows the proposed custom-domain setup for Tower. The embedded device has a separate userspace network stack, following the [tsnet model](https://tailscale.com/docs/features/tsnet). This is not proof of a packaged Rust implementation. It does not magically provide custom DNS or wildcard certificates. DNS ownership, advertised addresses, port policy and visitor grants must still agree. Do not point a new wildcard at the old host IP. Retire only obsolete Parcela routes during a separately approved cutover. Keep unrelated sites and the host node untouched.

### Coexistence choices

| Strategy | Advantage | Cost and decision |
| --- | --- | --- |
| Exact loopback `:1443` | Free of standard web-port assumptions. Leaves 80 and 443 available even for a proxy installed later. | Port appears in URLs and callback configuration. **Default.** |
| Exact loopback `:443` | Clean HTTPS links, one machine listener for all enrolled users | Needs explicit platform socket allocation and exclusive use of that loopback port. Can prevent a later wildcard proxy from starting. **Supported when selected.** |
| Extra loopback `:443` beside the main port | Portless URLs while links with the main port keep working. | Operator opt-in with `--https-443 true`. Require both extra sockets. Serve them from the same edge instead of forwarding to the main port. |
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

- Open an approved preview with an actual browser on a second device. Require the app's DOM in that browser, root-relative JavaScript, a redirect to `/login`, `fetch('/api')`, a host-only root cookie, SPA deep-link reload and a local WebSocket. Verify paths start at `/` and never include the review path. Prove no guest HTML reaches the control host. Two repositories with PR 42 and two launches of the same SHA must have separate grants and state.
- Run two OS accounts racing for the same canonical label. Retry an operation after the reply is lost. Reopen a stopped bookmark, rename the branch, remove it, then reinstall with a populated browser profile. Inspect the actual host, cookie and worker state on the replacement service.
- Exercise both platforms with local, address-specific, wildcard, dual-stack and socket-activated incumbents. Start the other proxy first and last. Verify explicit refusal, restart stability, authority and certificate selection, and unchanged staging through an independent client. Test 80 busy with 443 free and both candidate HTTPS ports busy.
- Force the allocator to return the same suffix twice. Race two normalized labels, then remove one, restart and try to assign its retired name. Prove the original claim and unrelated data never move. Verify a failed external registration cannot change a working local URL.
- With no operator DNS, test two Services from one device. After closing the one-time SSH session, confirm independent app approvals from the private dashboard, wrong-host refusal, unshare during a stream, no other advertisement changes and recovery after a crash. Verify one endpoint never receives another endpoint's host-only cookie. Confirm the browser can still set a parent-domain cookie in a disposable test tailnet and document the consequence.
- Check that identical wildcard DNS, stale DNS, mismatched SNI, rejected browser grants and a lost embedded device cannot route to another site. Repeat on LAN and tailnet with authorized disposable fixtures. Do not infer success from host socket inventory alone.
