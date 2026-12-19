# Native ingress engineering and acceptance contract

Companion to the [product requirements](native-ingress.md). This is the approved contract for implementation and testing. No production feature or platform is certified by this document.

## Evidence and alternatives

### What ran

The original observations in this table are from disposable Linux x86-64 loopback fixtures on 19 December 2026. No system trust or external exposure was required.

| Path | Experiment | Observation |
| --- | --- | --- |
| Released v0.14.0 and Caddy 2.11.9 | Hold a stream on A during three starts and stops of B under one account. Compare a quiet window and a status read. | Controls continued streaming. All six mutations closed A's WebSocket while A still answered HTTP 200. |
| Separate stable Caddy configuration and test router | Repeat with static upstream sockets and issue certificates for allowlisted names. | All six samples stayed open. Unknown TLS name refused. The local OpenSSL client rejected a blanket `*.localhost` certificate. |
| Native Rust proof of concept | One HTTPS listener, two HTTP fixtures, two exact-name certificates. Reuse one A WebSocket and one B HTTP/2 connection. In each of three runs, add and withdraw B 30 times. | All 60 mutations per run preserved both connections. B requests switched between 200 and 503. All 30 B WebSockets per run disconnected on withdrawal. A disconnected on its own withdrawal. |
| Identity checks in the native fixture | Unknown SNI, mismatched Host and HTTP/2 authority, duplicate registration | TLS refused the unknown name. Both mismatches returned 421. A duplicate claim failed and the incumbent still served traffic. |

The native harness used Tokio 1.54.2, Hyper 1.13.1, hyper-util 0.1.22, rustls 0.23.49, tokio-rustls 0.26.6 and rcgen 0.14.12. Node provided client and backend fixtures only. These are observations, not dependency pins. Self-signed leaves were pinned separately after a common two-leaf trust list failed verification. The harness used a fixed map and test commands on stdin. Withdrawal closed upgraded TCP streams. It did not implement graceful close, active HTTP/2 stream cancellation, machine enrollment, real CA trust, production backend verification or concurrent account isolation.

**Implementation evidence, 19 December 2026.** The Rust loopback listener passed 13 focused unit tests on Linux x86-64 and macOS arm64. After fixing a withdrawal race, three 100-cycle runs on Linux and one on macOS preserved A while repeatedly publishing and withdrawing B. Each run acknowledged 302 WebSocket ping and event pairs. B's WebSocket and SSE stream ended, its HTTP/2 connection survived, streaming uploads and requests waiting for headers returned 503, and both backend sockets closed within the two-second test deadline. The test also verifies WebSocket Origin and cookie filtering. The fixture uses an ephemeral CA, two fixed names, simulated account IDs and trusted fixture ports. The production CLI continues to use Caddy.

Run `scripts/check-native` with Node 24 or newer. The [current Linux evidence](native-ingress-evidence.md) extends the original probe with per-grant cancellation, HTTP/1.1 and HTTP/2 framing and filtering, informational responses, selected trailers and a response-header deadline that starts after upload. Browser HMR, listener ownership and issuer tests run separately. The protocol probe alone cannot prove machine enrollment, sleep recovery, browser trust or network sharing.

**Reproduce in Gate A.** In an isolated test root, reserve explicit free loopback ports for the edge, A and B. Point `alpha.localhost` and `beta.localhost` to the test edge in the client only. Verify each TLS hostname. Keep A sending acknowledged pings, preserve the B HTTP/2 session identity, and forbid client reconnection. On every iteration verify B serves its own bytes over HTTP/1.1 and HTTP/2, open B's WebSocket, withdraw B and verify stream termination and subsequent 503. Reject duplicate publication and mismatched authority. Verify every backend, listener and private socket is gone after teardown. Repeat with real supervisors, real trust in a disposable client and two UIDs before treating the result as production evidence.

### What to build

[Caddy's automatic HTTPS](https://caddyserver.com/docs/automatic-https), [reverse proxy documentation](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy) and [JSON module reference](https://caddyserver.com/docs/json/apps/http/servers/routes/handle/reverse_proxy/) describe product behavior. Use them to identify compatibility cases. The wire contracts come from the HTTP and TLS standards and the behavior Parcela promises. Do not implement Caddyfile parsing, an admin API, a general configuration engine, arbitrary upstream selection or a public ACME client.

| Option | Decision |
| --- | --- |
| Caddy with a stable backend | Feasible reference path. Still requires maintaining two executables and an extra routing boundary. Keep only as a pinned baseline in a separate test job. |
| [Pingora](https://github.com/cloudflare/pingora) | Viable proxy framework. Its project describes rustls support as experimental at review time. Revisit if the smaller stack cannot meet streaming or resource limits on both platforms. |
| Tokio, [Hyper](https://github.com/hyperium/hyper), hyper-util, rustls and rcgen | Preferred. Use [streaming bodies](https://docs.rs/hyper/latest/hyper/body/), [upgrade support](https://docs.rs/hyper/latest/hyper/upgrade/) and [connection builders](https://docs.rs/hyper-util/latest/hyper_util/server/conn/auto/struct.Builder.html). Parcela implements admission, lifecycle, forwarding policy and observability. |
| Bespoke protocol and cryptography implementation | Excluded. Use supported libraries for parsing, TLS, signatures, keys and certificate construction. |

Pin reviewed releases, select a supported [rustls provider](https://docs.rs/rustls/latest/rustls/crypto/struct.CryptoProvider.html), verify minimum Rust compatibility, dependency advisories, license notices, executable size and builds on all four release targets. The candidate explicitly selects the AWS-LC provider for rustls and rcgen. Product code must stay separate from fixture-only trust and routing shortcuts.

## Listeners and authorities

| Source | Address and protocol | Target and restrictions |
| --- | --- | --- |
| Default local | Exact loopback on TCP 1443. Cover both `127.0.0.1` and `::1` when the platform resolves both. | Only registered local names and dashboard origins. No forwarded header can select this listener. A conflicting default requires an explicit machine port choice. |
| Operator-selected portless local | Use loopback TCP 443 in place of 1443. No port 80 or UDP listener. | OS-owned exact sockets. Reject overlap with wildcard, dual-stack or socket-activated incumbents. Never silently rebind or change another service. See [coexistence tests](native-ingress-urls.md#what-the-installer-must-do). |
| LAN | Explicit private interface and address, HTTPS on the configured port or assigned 443 | Approved browser, matching hostname, account, service and grant. Withdraw mDNS on interface loss. No loopback routes. |
| Remote dashboard | Opted-in device FQDN only on its virtual TCP 443. No Service registration. | Exact user-owned peer, operator-enabled enrollment, paired passkey and active owner session. Never accept an app hostname or local login ticket here. |
| Tailnet apps | One embedded network client per installation. Private TCP 443 on the device IP for wildcard DNS or on a dedicated Tailscale Service IP per shared endpoint. | Require authenticated peer, matching account, exact hostname, certificate, active run and browser grant. No host port mapping. |
| Review controls | Same device and port, exact operator-reserved control site | GitHub authorization, confirmation, status and stop. No guest content here. |
| PR application | Separate wildcard on a dedicated preview site, fresh exact hostname per launch | Only the admitted review browser and one broker-owned guest channel. No control or dashboard access. |
| Control | OS-protected Unix sockets under a machine-owned runtime directory | Versioned CLI, enrollment, policy and registration operations. Never expose this socket protocol over TCP. The private web UI has a separate, limited set of actions. |
| Backend | Default dynamically leased TCP ports 20000–29999 on loopback, private Unix sockets or an approved guest channel | Account agent selects the verified destination. Exclude all assigned ingress ports from allocation. |

### Embedded tailnet transport

1. Start only after operator enrollment. One userspace device per installation. No host daemon socket, host Serve rules, TUN, exit node, subnet routes, general forwarding or Funnel. Bind only virtual TCP 443 on the authorized addresses. Verify peer identity on the actual connection. Never accept identity from the request.
2. Serialize enrollment and protect one persistent device identity. Reconnect with the same keys. On revocation, unexpected addresses or identity loss, withdraw affected grants and end streams. Never create a duplicate on retry or modify the host identity.
3. Choose one installation-wide naming policy. A missing prerequisite disables sharing. Never fall back to another policy, ports, paths, LAN or a publicly reachable proxy. A policy change drains remote grants and requires new approvals.
4. Prototype [tsnet](https://tailscale.com/docs/reference/tsnet-server-api) as the single packaged transport for both policies. Keep the policy, HTTP handling and backend selection in the native edge. Treat the embedded TLS listener as part of that edge. Require the original peer, verified destination, SNI, negotiated protocol and unmodified HTTP stream. Prove these properties, certificate renewal, login and revocation, direct and relayed TCP, packaging, licensing and binary size on Linux and macOS before enabling the relevant capability. The [Rust SDK](https://github.com/tailscale/tailscale-rs#unsupported) currently lists MagicDNS and HTTPS certificates as unsupported. No second SDK, host CLI fallback or user-installed Go runtime.
5. Verify local HTTPS offline without Tailscale. Exercise LAN independently. Adding or removing this device must leave host networking and staging services unchanged.

**Services policy.** The operator selects `names: services`, configures the tagged identity through enrollment and omits `zones`. Limit it to trusted apps in one mutually trusted tailnet group. Do not issue Service names for reviews or dashboards. The optional private dashboard has its own exact node FQDN under either app policy.

- Reserve a stable opaque Service label for one endpoint. Derive `app-<suffix>` from the endpoint allocation and check the entire label for uniqueness regardless of the local project name. Keep retired claims. Fail on an external collision after assignment and leave the local app running. A planned name may be printed before it exists. Never advertise or request a certificate at `up`.
- The admin defines the named Service and TCP 443 endpoint, authorizes exactly this tagged host, permits intended clients and approves the host manually or by policy. Respect [Service setup and approval](https://tailscale.com/docs/features/tsnet/how-to/register-service). Do not request an admin API token. The tailnet admin must verify sole host assignment in the control plane. Never adopt an existing Service by spelling alone. Another approved host could receive requests. Block activation on a missing operator confirmation or any known ownership mismatch. The embedded client cannot guarantee a future admin will never add another host.
- On explicit share, bind the Service listener, verify its assigned identity, FQDN, VIP, approval, TLS chain and expected origin before admission. Require a matching peer, Service destination, SNI and authority on each request. A different authority on a reused connection fails. No wildcard or device-hostname fallback. Report pending admin action without granting access.
- On unshare, close admission and streams immediately and withdraw the advertisement. Verify withdrawal on both graceful stop and recovery. Keep the definition reserved to the same endpoint. On removal, report the exact retired definition for operator cleanup. Never recycle it for a different workspace.

**Domains policy.** Print the target device address, wildcard records, certificate requirements and minimal network grant. Validate the assigned zone and TLS. Reserve separate account zones, an exact review control site and a separate preview wildcard when reviews are enabled. No per-worktree DNS, certificates, network identities or ACL edits. Use host-only app cookies and protect Parcela cookies with `__Host-`.

### Remote dashboard

[PARC-92](https://vostro.lostcoords.com/i/lostcoords/PARC-92) replaces the proposed tunnel. The [Mac walkthrough](native-ingress.md#headless-tower-from-a-mac) is the acceptance path. Start with a Linux systemd host and a Mac browser. Require the same cold-boot proof before offering another OS as a headless host.

1. **Private address.** At enrollment, persist a generated `parcela-<16 random Base32 characters>` device name. Use its actual verified MagicDNS FQDN, including any collision adjustment. Explain [certificate log visibility](https://tailscale.com/docs/how-to/set-up-https-certificates) before issuance. Reserve the exact name for control only, even when disabled. Check the virtual destination, SNI and HTTP authority together. Require authenticated private ingress, valid TLS and renewal. Deny unknown hosts. No local ticket, forwarded identity header, public listener or custom app domain can grant access.
2. **First pairing.** Only an interactive `parcela ui` request on the owner socket can open a five-minute pairing window for a permitted enrollment. No silent action on login. Use the embedded [peer lookup](https://tailscale.com/docs/reference/tsnet-server-api) on the real connection. Require a permitted user-owned peer. Reject tagged, shared, unidentified or revoked peers. Show no account inventory before authentication. Bind one pending challenge to the enrollment, installation, tailnet, stable peer and user IDs, browser session, origin, public credential and deadline. Rate-limit attempts. Display a comparison code on both devices. Confirm exactly that pending request from the invoking account. Consume it atomically. The code alone grants nothing. Closing the terminal before confirmation, expiry, rejection or identity changes invalidate pending requests.
3. **Return visits.** Require a user-verified [WebAuthn assertion](https://www.w3.org/TR/webauthn-3/) using a maintained library, fresh single-use challenge, exact HTTPS origin and exact device FQDN as RP ID. Require user verification at registration too. The passkey can sync. Require the same live peer and user as well. Route only to the account bound by enrollment. One account per remote peer and session. Never select by a path, request header, display name or browser-supplied UID. Reject conflicting bindings. Keep public credential records and sessions with the account agent. The edge only needs the protected peer-to-enrollment binding for dispatch.
4. **Authority.** Apply B1 to both dashboard origins. Serve only packaged UI assets. Render logs and project data as inert text. Use separate host-only session cookies, no cross-origin reads or app-supplied markup. Recheck the binding on requests, upgrades and active streams. Bound sessions to 12 hours and invalidate on agent restart, logout or network authority loss. Never restore a session on reboot. Permit ordinary owner actions on registered projects, including start and share with confirmation. Forbid shell access, arbitrary commands, new project paths, machine policy, credential export, trust changes and pairing new control devices from the remote UI.
5. **Availability and revocation.** Start the enabled agent at boot without starting projects. The edge must never substitute another account when an agent is down. Refuse access if identity cannot be verified. Revoke a device through the owning terminal or a surviving owner session. Remove both binding and credential, close in-flight sessions and streams and record the decision. Fail closed across partial writes. A changed peer or user ID, dashboard hostname, replaced enrollment or reset requires pairing again. A routine certificate renewal for the same verified name does not.

### Machine policy example

Illustrative target schema for an enrolled Linux machine. The default generated laptop file needs only the local listener and first account. The example permits one account to share and leaves the other local. The credentials below are operator-managed file references. This example contains no network grants or currently supported configuration for v0.14.

```yaml
schema: 1
local:
  address: 127.0.0.1
  port: 1443
accounts:
  - alias: davafons
    uid: 1001
    allow: [tailnet]
    remote_dashboard: true
  - alias: xyaman
    uid: 1002
    allow: []
tailnet:
  # Reserve the generated device name for the life of this installation.
  names: domains
  zones:
    - owner: davafons
      suffix: dev-a.example
      certificate: /etc/parcela/certs/davafons/chain.pem
      key: /etc/parcela/certs/davafons/key.pem
```

The enrollment store assigns each OS account an opaque ID tied to its identity at enrollment. A recycled UID cannot inherit the previous enrollment. Require explicit re-enrollment with `install` for a replacement identity and revoke stale account material. Check alias, UID, zone overlap, reserved names, certificate ownership, port conflicts and pairing requirements before an atomic policy update. No mutable owner-state or enrollment secrets in this file. A machine permission alone publishes nothing.

## Ownership, leases and failure containment

### Process boundaries

- **Installer.** Administrator-only maintenance mode. Verify root-owned, non-writable executable and config paths. Never execute a project command, resolve commands from a developer-controlled PATH or follow user-writable links as root. Use [systemd socket activation](https://www.freedesktop.org/software/systemd/man/latest/systemd.socket.html) or [launchd job definitions](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html) as platform mechanisms. Test descriptor inheritance, upgrades and logout behavior on each OS.
- **Edge.** Dedicated unprivileged service identity. Own listener dispatch, TLS sessions, a bounded table of immutable route snapshots, admission and stream cancellation. Persist namespace reservations, machine policy revisions and minimal audit metadata. No developer home scans, GitHub credentials, project DB writes, general shell or arbitrary destination API.
- **Account agent.** Runs as the developer. Start on demand on the first authorized CLI action for a local account. For an enrolled headless account, start the agent under that user at boot using an operator-provisioned OS job. Never start it from an incoming request. Attaches to the edge over a protected local channel. Retain user SQLite, user secrets and dashboard sessions in the account boundary. A workspace supervisor owns services and lifecycle locks. By default no login restore. Explicit restore at login requires supported user-service setup. On logout, surviving agents may keep running while their sessions are live. If the agent exits, withdraw its routes. A fresh login must revalidate ownership before reattaching.
- **Review service.** Dedicated unprivileged identity with a protected control origin. Own credentials, decisions and machine-wide guest admission. Only the edge receives preview traffic. Never hand control credentials to a guest.

Authenticate both sides of control and data channels with platform peer identity and the current enrollment and agent session. On Linux use [Unix peer credentials](https://man7.org/linux/man-pages/man7/unix.7.html). Verify the macOS peer-identity implementation separately. An OS UID authenticates an account, never an upstream, a visitor or a hostname. Require a machine-issued enrollment proof stored outside projects, revoke on account removal and require administrator re-enrollment after an identity mismatch. Same-user native code is inside that user's trust boundary.

Version the protocol independently of the CLI. Reject incompatible writers before mutation. Bind each request to an operation ID and allow safe retry of the same request after a lost reply. Return the applied revision, a redacted error code and a remedy.

Use a bounded control channel per account and a private HTTP channel to that account's agent for traffic. One implementation is a protected per-account Unix socket with peer identity and session verification on every new connection. Never trust a pathname alone. Carry an opaque route handle and generation over the authenticated channel. Strip private metadata before forwarding to an app. The agent resolves the handle against its local verified service table. No caller-supplied URL, socket path or port crosses into a generic edge dialer. Do not put SQLite queries, listener scans or certificate generation under a global request lock.

### Route lifecycle

```mermaid
stateDiagram-v2
    [*] --> Reserved: Register stable identity
    Reserved --> Verifying: Owner requests publication
    Verifying --> Published: Identity + readiness + current policy
    Verifying --> Unavailable: Conflict or failed prerequisite
    Published --> Draining: Stop, expiry, evidence loss or revocation
    Draining --> Reserved: Cancel streams and release backend
    Unavailable --> Verifying: Explicit retry or safe reconciliation
    Draining --> Unavailable: Evidence still missing
    Unavailable --> Reserved: Withdraw
    Reserved --> [*]: Explicit removal and origin retirement
```

1. Reserve `(listener, canonical authority)` to an enrolled account, workspace and service. Normalize case, explicit default port and DNS representation once. Deny ambiguous or invalid names. Reserve system and review names before apps. Reject overlapping tenant wildcards. Disable tenant names by default. A stale account or agent disconnect cannot make an existing browser origin available to another owner. Retire old names to avoid inheriting browser cookies and service workers.
2. Separate the workspace run from an endpoint publication. Order publications by run and then revision within a reservation. A restart of one service or a reconnect requires a fresh revision and verified backend identity. A newer run supersedes all previous revisions. A delayed message for a previous publication cannot renew, revoke or affect its replacement. An authenticated agent submits `publish` with workspace, endpoint, generation, verified backend handle, intended audience and deadline. The edge derives owner, namespace and allowed listeners from its enrollment and policy. Compare current machine epoch, policy revision, agent instance and expected generation. An identical retry is idempotent. A different owner gets a conflict without disturbing the winner.
3. The agent verifies the owner lock, boot identity, process birth identity, listener ownership and readiness. Replace mandatory `lsof` and `ps` with native OS facilities. On Linux evaluate [process file descriptors and socket identities](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) in the agent's namespace. On macOS validate supported process and socket inspection APIs against real dev servers. Fail closed on inaccessible or ambiguous evidence. Pin private sockets where stronger isolation is needed. Never assume a reused TCP port denotes the same service.
4. Commit a route atomically only after admission and upstream verification. Record a monotonically advancing registration revision and receive a lease ID. Separate route liveness from the lifetime of a browser grant. Recheck the live record on every HTTP request and before admitting an upgrade. Use a connection pool per owner, service and generation. Drop pools on replacement.
5. Start with one-second renewal and a five-second expiry. Renew independently of CLI connections. Use elapsed time that accounts for suspend or invalidate leases on wake before accepting traffic. Deadlines must never gain time from clock changes. Reject stale renewals, delayed withdrawals and old callbacks. On edge restart assign a fresh epoch, start empty and require re-verification. A disconnected authenticated channel immediately blocks new admissions on that channel. A silent freeze is bounded by lease expiry.
6. Withdrawal first closes admission, then cancels the relevant queued work and streams. Index active operations by enrollment, route, generation and grant. Revoke a single browser without closing other sessions. For a revoked HTTP/2 stream reset only that stream. Bound WebSocket close and finish transport teardown even for a stalled peer. Acknowledge only after cancellation or return an explicit failure. Previously delivered bytes cannot be recalled.
7. Machine policy changes are staged and validated before swapping snapshots. Apply revocations before accepting new routes. One unavailable optional listener cannot remove healthy listeners. If a bound interface, grant or certificate loses authorization, withdraw the affected route with a reason. Never fall back to a less restrictive path.

**Failure limits.** A machine edge crash disconnects all front-end streams. Supervisors and apps survive. A dead account agent affects only that account. A dead issuer blocks new certificate work and leaves valid loaded chains serving until expiry. A trusted app can still monopolize OS resources. Proxy quotas do not promise whole-machine compute isolation.

Apply global limits before identifying an authority. After identification bound handshakes, connections, HTTP/2 streams, queued bytes, route mutations, open upstreams and certificate jobs per account. Reserve control capacity for renewal, stop and revocation outside normal request queues. Reject overload predictably with 429 for an exceeded account request budget or 503 for unavailable capacity. Use bounded deadlines for stalled handshakes and headers. No unlimited body buffering or generic short timeouts on streaming responses.

## HTTPS and forwarding requirements

### Certificate ownership

- Follow [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280.html) for X.509 profiles and [RFC 9525](https://www.rfc-editor.org/rfc/rfc9525.html) for service identity. Use [rcgen](https://docs.rs/rcgen/latest/rcgen/struct.CertificateParams.html) or an equivalent maintained issuer. Use a machine root whose private key is accessible only during operator maintenance. Delegate leaf issuance to a dedicated low-privilege signer with a rotating intermediate. Restrict signing to eligible local names. Document and test key separation, permitted names, intermediate constraints, renewal, revocation and recovery before trusting it on a real machine.
- The issuer must independently check the enrolled name and allowed local namespace. Deny external DNS names, unregistered wildcards, arbitrary CSRs and arbitrary SAN lists. Never install user-provided CA material from a project. Keep issuer and TLS private keys out of developer processes, CLI output, guests and logs. Keep signing requests on private authenticated IPC, rate-limit issuance and coalesce concurrent requests for the same name.
- Use per-name leaves for `.localhost` and approved `.local` addresses. Preserve TLS for reserved stopped local bookmarks. Unknown SNI gets no certificate. Do not rely on `*.localhost`. Prefer cached keys with [rustls certificate selection](https://docs.rs/rustls/latest/rustls/server/trait.ResolvesServerCert.html). For cache misses use bounded asynchronous work after [ClientHello inspection](https://docs.rs/rustls/latest/rustls/server/struct.Acceptor.html). Never perform disk I/O or blocking signing in the synchronous certificate resolver.
- Start with 24-hour leaves refreshed before the last third of their validity. Cap every child at issuer expiry. Persist only protected keys with atomic writes and validate ownership and permissions before use. Exercise time jumps, sleep, concurrent renewal, short and expired chains, issuer loss and disk-full behavior. Warn well before operator intervention is needed. An untrusted machine root is a diagnostic, never permission to weaken client verification.
- Keep fingerprint inspection in `doctor`, an explicit trust prompt and removal by verified fingerprint. Explain which OS stores and devices trust the CA. Test clean and existing trust on supported OS releases, a fresh browser profile and non-browser clients. Uninstall never removes unrelated trust. A suspected key compromise requires retiring the exact old trust anchor and re-pairing affected clients.
- For operator domains, validate the assigned suffix, issuer chain, key match, SANs, validity and file protections before use. Atomically swap the entire chain on change, including a changed intermediate with an identical leaf. Verify the served chain. A failed renewal can keep the last valid chain only under the same authorized binding. Report `renewal_pending`, withdraw on expiry or binding removal and never substitute a local certificate.

### Protocol matrix

The compatibility baseline is the behavior in [router.rs](../src/proxy/router.rs), [the widget injector](../src/proxy/inject.rs), [the device gate](../src/proxy/devices.rs) and the [live fixture suite](../scripts/check-live). Test the external contract before deleting those implementations.

| Surface | Required behavior |
| --- | --- |
| TLS and HTTP | Offer TLS 1.2 and 1.3 with ALPN for HTTP/1.1 and HTTP/2. Support HTTP/1.1 to native app backends. Print HTTPS explicitly. Preserve application redirects without opening an HTTP redirect listener. No HTTP/3, h2c, generic CONNECT or open forward proxy. |
| Host selection | Authenticate listener context independently of headers. Require one valid effective authority. Match SNI, Host and HTTP/2 authority after canonicalization. Reject invalid syntax with 400 and mismatched authorities with 421. Unknown HTTP routes cannot fall through to another app. An eligible local stopped URL returns 503. Reject unknown external names without disclosing registry information. |
| Header handling | Remove hop-by-hop headers and fields named by Connection. Reconstruct only a negotiated upgrade. Replace forwarded host, scheme and client address from trusted transport context. Strip caller-controlled Parcela metadata, identity and upstream headers. Preserve application Authorization and cookies separately from management credentials. Block application attempts to set reserved cookies. |
| HTTP bodies | Stream uploads and downloads with backpressure and bounded buffers. Preserve path, escaping, query, redirect location, ETag, ranges, multiple Set-Cookie fields, compression, HEAD, 204, 304, 100 Continue, early hints and trailers where supported. Reject ambiguous framing. Never retry a partially forwarded write. Return 502 for failed upstream connections and 504 for a response-header deadline before a response begins. Cancel upstream work on disconnect. |
| WebSockets and events | Implement the HTTP/1.1 WebSocket handshake and bidirectional upgrade with bounded copy and cancellation. Support HMR clients and SSE without buffering. Keep unrelated streams alive through changes. Do not advertise HTTP/2 extended CONNECT until implemented and independently tested. Use the ordinary WebSocket fallback in browser acceptance tests. |
| Optional widget | Leave off until tested. Transform only eligible top-level HTML GET document responses. Carry forward the injector's 1 MiB and five-second inspection bounds. Preserve split/chunked tags, nonce selection, CSP, base URL behavior, early hints and pass-through on unsupported encodings. Never relax CSP or transform partial bodies. Remove stale size and validator headers only on modification. Exclude APIs, assets, WebSockets, frames and SSE. |
| Control paths | Scope control paths to the authorized origin and run. Reserve `/_parcela/` on local app origins. On the LAN reserve only certificate paths and, when enabled, the paired widget script, icon and state endpoints. Other LAN paths belong to the app. Never forward a tailnet request to dashboard handlers. Test every transport with the widget on and off. A live `HEAD /_parcela/unavailable` returns 204 with no-store and never calls the application. Only a stopped local navigation can link to the dashboard for an owner-confirmed start. Other stopped requests return 503. No start from a passive request. |
| Dashboard | Local ticket or dedicated remote passkey flow. Same-origin and action-header checks for both. No control credential is available to app code. Exclude LAN, app, review and preview listeners. Reject cross-account session and approval reuse. |
| Trusted workspace browser grants | Enforce approval before forwarding HTTP requests or upgrades. Unapproved document loads can display a waiting page. API calls receive 403 without creating pending requests. Keep pending requests at most 15 minutes and grants at most 12 hours or the run deadline. Revocation covers active streams. Only the signed-in owner's dashboard can decide. Expose LAN CA download and fingerprint instructions before admission, never private state. |
| Tailscale | Only authenticated embedded streams reach this listener. Treat forwarded identity headers as untrusted. Peer identity, binding, hostname and grant must agree. Closing an app removes only its own grant and streams. |
| LAN | Announce only authorized account-qualified mDNS names on the allowed link after the listener is ready. Verify conflicts independently. On interface replacement withdraw stale names and grants. No alternate direct port on relay removal. Use the same route logic for explicit LAN 443 and high ports. |

Normative references are [HTTP semantics](https://www.rfc-editor.org/rfc/rfc9110.html), [HTTP/1.1 framing](https://www.rfc-editor.org/rfc/rfc9112.html), [HTTP/2](https://www.rfc-editor.org/rfc/rfc9113.html), [WebSockets](https://www.rfc-editor.org/rfc/rfc6455.html) and [HTTP/2 extended CONNECT](https://www.rfc-editor.org/rfc/rfc8441.html). Set explicit [HTTP/1 limits and timers](https://docs.rs/hyper/latest/hyper/server/conn/http1/struct.Builder.html) and [HTTP/2 stream and header budgets](https://docs.rs/hyper/latest/hyper/server/conn/http2/struct.Builder.html). Treat unsupported behavior as a documented compatibility decision before release.

## Boundary review

An independent review of local main `ab0466c600c3` found cases where a convenient UI, a successful TLS handshake or a healthy process still gives the wrong answer. The requirements below apply to the replacement. A source reference describes the baseline, not a completed fix. Use tests B1–B12 alongside N1–N11. Each failure blocks its corresponding feature.

| Release blocker | Tracked work | First proof |
| --- | --- | --- |
| App page holds control credentials, stale browser state | [PARC-104](https://vostro.lostcoords.com/i/lostcoords/PARC-104) | B1–B4 with an existing browser profile |
| Pending or stalled stream outlives its grant | [PARC-99](https://vostro.lostcoords.com/i/lostcoords/PARC-99) | B5 plus N5 with a stalled HTTP/2 client |
| Local-only app binds to all interfaces, ports collide | [PARC-105](https://vostro.lostcoords.com/i/lostcoords/PARC-105) | B6–B7 with two OS users |
| Resource cleanup targets a reused label | [PARC-106](https://vostro.lostcoords.com/i/lostcoords/PARC-106) | B8 on the same container engine |
| Share appears healthy while the app rejects the host | [PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101) | B9 with a real project and second device |
| Direct browser authorization, guest transport and cleanup | [PARC-107](https://vostro.lostcoords.com/i/lostcoords/PARC-107) | B10–B12 and N10 under the private test repository |

### Who authorizes what

| Person or process | Proof and scope | Must never imply |
| --- | --- | --- |
| Operator | Administrator-authorized install, immutable policy revision, account enrollment and machine keys | Authority for a project to run as the operator |
| Developer CLI | OS peer credentials plus current enrollment on a private socket | Identity of a browser on the same machine |
| Local dashboard browser | Exchange a single-use ticket on the reserved local account origin within five minutes. Session expires within 12 hours or on account disable, agent replacement or logout. | Another account, review session or permanent device enrollment |
| Remote dashboard browser | Dedicated device FQDN, live allowed peer and user, matching owner enrollment, user-verified passkey and time-bounded account session | Authority for other accounts, automatic app pairing or automatic PR approval |
| Local app visitor | Access to the machine's loopback network. The app supplies its own login. | Private to one UID. Another user on the machine may reach it. |
| LAN or tailnet browser | Current network policy and explicit app-specific browser pairing for the live grant. Bind the authenticated peer on tailnet too. | Control, dashboard, another endpoint or a subsequent run |
| GitHub reviewer | Current GitHub identity, exact repository, current role, allowlist and independent approval of the selected revision | Permission to run on the host, change repository settings or run a new revision |
| Preview browser | Short-lived server-side permission for one host, run, peer and signed-in reviewer | General authority over the VM, access to other launches or a read-only guarantee |
| Agent | Same-user native work inherits that OS user's real authority. Untrusted work belongs in a guest. | Safe confinement by an API permission, checkout or Git branch |

**B1 · Control origin.** The baseline `src/proxy/dashboard/widget.js` and `unavailable.js` use app-side authorization. Remove that path from the replacement. A script in the app, an extension of that app or an old service worker must have no authority over local logs, pairing, commands or guest actions. Keep the dashboard in its own reserved origin with a minimal static client. For local UI only, exchange the short-lived ticket once, erase the fragment immediately and set a server-backed `__Host-` cookie with Secure, HttpOnly, Path=/ and SameSite=Strict. Invalidate the server session on logout. Never put tokens in query strings, app HTML, referrers, analytics or logs. Scrub the one-use launch fragment from history before loading other resources. Do not send credentials to a dashboard tab opened from an app.

Use exact HTTPS Origin, a session-bound anti-forgery token and a non-simple action header for writes. Reject cross-origin and missing-origin writes. Deny cross-origin reads, embedding and opener access. Restrict scripts and connections to the dashboard, forbid framing and disable caching. A confirmation binds the enrolled user, intended operation, workspace ID, run, checkout identity, configuration digest and expiry. Re-evaluate before acting. If the checkout, hook or target changed, show the new plan. Test two logged-in browsers, stale tabs, replay, a changed manifest and an app-origin script. See [OWASP's browser request guidance](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html).

**B2 · Pairing for trusted workspaces.** Preview admission uses B10 exclusively. Only a top-level navigation can offer pairing. Require the visitor to request it, compare a short code out of band and show the exact app, peer, expiry and requested scope to its owner. Rate-limit per peer and grant. Denial ends that request. Each pending request expires within 15 minutes. Pairing establishes browser access to one app, not proof of a person's name. Decide only through the owner's signed-in dashboard, local or remote. Show the exact host, scope, peer and expiry. Recheck ownership and grant generation immediately before applying. No automatic approval based on a shared link, a code alone or a preexisting dashboard session. Keep admission separate from app credentials. Reject duplicate management cookies. Validate trust against a fingerprint obtained through the owner dashboard or terminal, never solely from a page on the untrusted connection. Test copied links, rejected and expired codes, stale cookies, peer loss, policy changes and existing streams. Never issue a bearer shared with the app.

```mermaid
sequenceDiagram
    participant V as Visiting browser
    participant E as Private edge
    participant D as Owner dashboard
    participant A as App
    V->>E: Open a shared hostname
    E-->>V: Pairing offer without app bytes
    V->>E: Request one browser grant
    E-->>D: Pending request, scope and code
    D->>E: Owner confirms code and current run
    E-->>V: Host-only grant cookie
    V->>E: Request or WebSocket handshake
    E->>A: Verified request without control credentials
    D->>E: Revoke the browser grant
    E->>A: Cancel this grant's upstream work
    E-->>V: End affected streams
    E-->>D: Report drain result
```

### Browser and HTTP behavior

**B3 · Origin lifetime.** Follow the [name decision](native-ingress-urls.md#the-name-decision). Generate a collision-checked random 50-bit suffix for a trusted endpoint and at least 80 bits for a preview launch or dashboard registration. The suffix is public, never a credential. Never automatically recycle names. Treat the exact operator-managed review control domain as a long-lived trusted site. Keep it exclusively for that purpose, revalidate its ownership after reset and rotate it if ownership is uncertain. Never let a project choose a previously owned host. Reserve names for stopped workspaces and retire them on removal. A clean installation generates fresh names even if the checkout, UID and DNS zone look identical. Test a real profile containing old cookies, IndexedDB, local storage, Cache Storage and an active [service worker](https://developer.mozilla.org/en-US/docs/Web/API/Service_Worker_API) through removal, re-enrollment and clean install. Verify no new app, dashboard or preview receives the old origin.

An app response can set host-only application cookies. Drop reserved names and any Set-Cookie with Domain, keeping each accepted field separate. A proxy cannot infer which domains supplied incoming cookies or stop JavaScript from writing broader cookies. [Cookie scope](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Set-Cookie) and [script access](https://developer.mozilla.org/en-US/docs/Web/API/Document/cookie) are distinct from origin checks. Use separate registrable domains for different trust groups. Treat siblings in one app zone as mutually trusted. Reject overlapping zones and review control aliases. Do not use a parent's production login domain. Verify callbacks and HTTPS ports with a browser. Document apps requiring cross-subdomain cookies as unsupported in this release.

**B4 · Caches.** No edge response cache. Pass through local application caching semantics on unchanged content. For shared app traffic override cache directives with `private, no-store` and never reuse an authenticated response for a different grant. For pairing, stopped pages, redirects generated by Parcela, errors, control data and review control pages always use `no-store`. Recheck admission before conditional requests, ranges and HEAD. Never produce a shared 304 for an unapproved client. Preserve Vary and content negotiation. For transformed HTML, drop stale entity validators, integrity metadata and length, avoid partial responses and prevent reuse of previously injected content. An unknown encoding passes through unchanged.

Test fresh and stale browser caches, back/forward navigation, offline mode, compressed and conditional responses and a service-worker-controlled reload after revoke. [HTTP cache controls](https://www.rfc-editor.org/rfc/rfc9111.html#section-5.2.2.5) cannot erase a screenshot, downloaded data or content cached by scripts. Show “Access ended” only for network access. Do not automatically clear other sites' cookies or storage.

**B5 · HTTP and streams.** Validate the effective authority on each request, including reused connections. Test connection coalescing, H2 authority disagreement, absolute-form targets, duplicate framing, connection-nominated security headers, 1xx, 204, HEAD, redirects, invalid upgrades and cancellation before and after headers. Follow [HTTP semantics](https://www.rfc-editor.org/rfc/rfc9110.html#section-7.6.1) and [HTTP/1.1 framing](https://www.rfc-editor.org/rfc/rfc9112.html#section-6.3). Do not rewrite application CORS or weaken CSP. No retries of writes. Report upstream failure before headers as 502, header timeout as 504 and withdrawal as 503. After headers, terminate only the affected stream.

Browser WebSockets require one exact matching HTTPS Origin, valid version and key, bound authority, current grant on shared routes and validated backend handshake. Cross-origin and originless upgrades are unsupported. The upstream still authenticates the application. Preserve negotiated protocols, extensions and bidirectional backpressure. Follow [OWASP's WebSocket guidance](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html). Revoke through a cancellation task independent of further body polls. Count pending handshakes, blocked writes and upstream requests until termination. Test an HTTP/2 zero-window client, a stalled WebSocket, SSE reconnect with Last-Event-ID, slow upload, pending headers and a second permitted stream on the same connection. Acknowledge successful revocation only after drain completes. Return a distinct pending or failed result on timeout and keep admission closed.

### Process, data and recovery

**B6 · Direct listeners.** The current `src/process.rs` accepts wildcard binds. Require loopback-only evidence on IPv4 and IPv6 for every declared local service, named port and published container port before readiness and on revalidation. Detect a second wildcard socket and dual-stack listeners. Stop the offending owned service and show the exact address and corrective configuration. Never kill a conflicting stranger. Verify process and socket identity again after connecting and before sending request bytes. Test a lost listener with an immediate replacement. A native process can open unrelated sockets or briefly bind before detection. Parcela cannot promise network confinement for arbitrary host code. Use a guest when confinement is required.

**B7 · Port ownership and launch context.** Reserve all required ports atomically for the account and run before any setup hook, across every enrolled user. Retain leases through setup and verified cleanup. Reserve an actual socket when the runtime supports inheritance, otherwise recheck the bind before publication. After an edge restart reconcile surviving reservations before accepting conflicting starts. Test two users, a one-port range, setup blocked, worker crash and stop during recovery. The loser never executes hooks.

Start account agents with a clean environment. Resolve project tools, declared secrets, explicit unsets and Docker context per launch. Never copy an earlier shell's PATH, credentials or agent sockets into unrelated runs. Test a marker from shell A, a launch in checkout B and a browser launch from another account. Report missing context. Require no version manager, dashboard or working checkout for generation-checked status, stop and revoke.

**B8 · Data ownership.** Bind storage to an immutable, owner-private resource identity distinct from the display label and run. Include that identity in Compose project names. Pin the engine and verify labels, volumes and current identity before cleanup. [Docker engine access](https://docs.docker.com/engine/security/) is privileged. Never give its socket to the edge or review guest. Keep an owner-readable inventory of data outside disposable settings. Clean installation preserves data and never auto-adopts it. If matching retained data might be present, stop before setup and explain how to inspect it. Test two identical labels on one engine, an engine switch, interrupted cleanup, retained Compose volume, SQLite file, PostgreSQL database and snapshot. No implicit teardown, data reassignment or setup rerun.

**B9 · Late sharing.** `src/environment/variables.rs` builds allowed hosts when a process starts. Pass exact candidate origins separately from live grants. On a running Rails or Vite fixture verify allowed-host checks, form submission, redirects, session cookies, API paths and real browser HMR through the external origin. Confirm the PID stays unchanged and sibling services stay private. A new domain, redirect allowlist or callback requirement can require a deliberate restart or app configuration. Never broaden project permissions automatically. Test a route with a working network path but a rejected application Host. Preserve local access and report the failed layer.

### One execution path for pull requests

**B10 · Reviewer authorization and browser delivery.** The old personal and team paths check permission at different points during image capture. Retire both as launch mechanisms for the replacement. Keep the inbox read-only and authorize every launch through the review service on a dedicated trusted site. Use the [review URL flow](native-ingress-urls.md#where-the-app-actually-starts) and never load PR content on the trusted origin.

- Sign in via the [GitHub App user flow](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app) using a pinned HTTPS callback, browser-bound single-use state and PKCE. Consume within five minutes. Limit the control session to 15 minutes. Verify the immutable repository ID, current private repository policy and user permission. Require an allowlisted maintainer or administrator to launch.
- Use [repository-restricted installation tokens](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app) for the tasks that require them. Separate listing, approved source read and optional Checks write. Withhold the App key and every token from the guest. Do not use the developer's ambient CLI login. No comment permission required.
- Before giving a VM any source, require the pinned private repository, independent approval of the exact head, unchanged base and the existing author, draft and fork restrictions. Match the GitHub user by immutable identity. Check policy and reviewer authority at confirmation and again before boot. Return `busy` if all slots are occupied. Never defer a launch. Bind consent to the exact revision, target browser, source scope, trusted image digest, clock deadline and a one-use operation ID. A stale decision cannot start a guest.
- The trusted site must show that the **app's scripts run in the local browser**. The reviewer must accept this for the selected revision. Do not enable direct previews for arbitrary contributors. If the owner cannot authorize the browser to run that code or cannot tolerate disclosure of inputs supplied to the guest, leave the PR as a listing. Do not silently fall back to running the branch on the host.
- Use a single-use admission ticket valid for at most 60 seconds, bound to the launch, exact pristine preview hostname, peer and authorized session. Deliver by POST from the exact trusted review origin to the edge. No query bearer, parent-domain cookie or client-supplied destination. Enforce the exact Origin, check the grant and consume the ticket atomically before the first application response. A failed or interrupted handoff fails closed. Reserve only the exact admission path on the preview origin. The edge handles it for every method, including after admission and revocation. Never send the exchange path, body, headers or ticket to the guest. Do not repeat bootstrap against an origin that already served guest code.
- Issue a host-only `__Host-` session cookie with Secure, HttpOnly, Path=/ and SameSite=Strict. Finish navigation to `/` from a minimal no-store same-origin bootstrap page. Validate the actual cross-site handoff in browsers. No application login tokens, dashboard credentials or GitHub secrets are copied into this session. Keep the trusted launch page isolated from the new tab. Never rely on an opener, shared DOM or framing. Set `Referrer-Policy: strict-origin` on the handoff so the preview receives no repository path. Verify the POST carries the exact Origin and reject a missing or null Origin. Reject bearer replay and duplicated reserved cookies. A copied preview URL alone grants nothing.
- Require a current private peer, server-side session, run-specific grant, exact SNI and exact authority on every request, including WebSocket upgrades. Enforce exact same-origin browser writes. Maintain a short reviewer authorization lease with a maximum age of 20 seconds from the last positive GitHub check. Recheck before first delivery and renew before expiry. A changed head, base, membership, dismissal, logout, peer loss or expiry cancels access as soon as known. Failed or delayed verification must not extend the deadline. Terminate active streams as well as new admissions. Report the revalidation interval and stream-drain delay. Immediate external revocation is not guaranteed.
- Expire a launch confirmation after 60 seconds. Bound the guest to five minutes from start. Create a trusted progress tab on the initial click, then post the single-use ticket in that tab only when ready. If blocked, offer an explicit Open action on the trusted page. Stop immediately on explicit cancellation. No sliding extension based on browser requests, polling or activity. Keep Stop on the trusted page and available after the app tab closes. Never report that closing a connection erased delivered code or browser data.

```mermaid
sequenceDiagram
    participant R as Reviewer browser
    participant C as Control site and review service
    participant E as Private HTTPS edge
    participant M as Guest app
    R->>C: Sign in and confirm exact revision
    C->>E: Bind fresh host and pending grant
    C-->>R: One-use admission form
    R->>E: POST to unused preview origin
    E-->>R: Host-only session and launch page
    R->>E: GET /
    E->>C: Open stream for this grant
    C->>M: GET / via private channel
    M-->>C: App response
    C-->>E: Response stream
    E-->>R: Filtered app HTML
    C->>E: Authority lost or deadline reached
    E-->>C: Confirm closed channels
    C->>M: Destroy guest and verify exit
    E-->>R: Reject further requests
```

**B11 · VM and application boundary.** Keep a single Linux x86-64 KVM/QEMU implementation. A Git worktree separates edits and Compose can organize dependencies. Neither is the chosen boundary for PR execution. Use a supported virtualization target and minimal emulated devices under the [QEMU security model](https://www.qemu.org/docs/master/system/security.html). Reconsider [Firecracker](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md) only if measured startup, density or confinement requirements justify a second implementation. No shared writable guest, generic tunnel, host checkout, container socket, VM desktop, SSH, terminal or command endpoint.

1. The broker verifies an immutable source manifest, exact approved Git objects and trusted image before boot. Bound all input sizes and reject escaping links, path traversal and unverified external content. Never execute branch hooks or build code on the host. Do not send repository history, other checkouts, production credentials or a developer's environment. Use purpose-built synthetic fixtures. A private repo may itself contain secrets. Exclude unsuitable repositories even if the branch has approval.
2. Run QEMU as a dedicated unprivileged identity with enforced budgets, immutable base and disposable scratch storage. Boot one source export without a checkout manager, child Parcela server, nested proxy or account agent. The guest has no routable NIC, Internet access, directory mounts, shared mutable caches, forwarded credentials or host port. A read-only image can be reused. Writable app files, database, queue, browser grant, private channel and resource allocation are per launch.
3. Replace the current `scripts/live/review_guest.py` CLI invocation, guest Chromium, screenshot protocol and image dependency on Caddy with a private guest launcher. It starts the approved offline recipe through the supervisor library on a fixed guest loopback endpoint. No host enrollment, CA, browser or public CLI switches in the guest. If dependencies are missing, report the missing capability. Do not fetch from the Internet or borrow production data.
4. Bind one broker-owned data channel to the verified process and launch. Prototype a bounded virtio-serial transport with independent stream IDs and backpressure for the selected app. The trusted broker initiates requests. The guest-side bridge connects only to the selected guest loopback service. The host must treat the entire guest, including its bridge, as untrusted. No message may select a host address, pathname, service or executable. Separate the control protocol from app bytes. Tear down on malformed, oversized, unsolicited or stale messages. Prove cancellation, connection limits and concurrent asset loading before committing to this transport.
5. Terminate HTTPS at the private edge. Preserve root paths, escaping, query strings, methods and the public authority. Supply the approved external HTTPS origin to the guest. Support streaming HTTP, SSE and same-origin WebSocket upgrades. No general CONNECT, other exposed ports, widget, admin paths, host-level headers or GitHub tokens. Strip management cookies in both directions. Reject parent-domain cookies, disallow guest-controlled routing metadata and isolate control responses from application responses. Do not allow a guest to install redirects or keys for the control site. Require dedicated preview DNS and certificate coverage before launch.
6. Browser delivery is intentionally different from host isolation. Browser code can make network requests, follow links, store data and relay information from the guest. A VM without a NIC does not imply confidential execution or an offline browser. Use a dedicated preview site with no production accounts, unrelated applications or shared secrets. Only mutually trusted frontend code with disposable data may use one preview wildcard. Require separate registrable domains for different trust groups or refuse launch. Sibling hostnames alone are insufficient. Do not claim isolation from the reviewer's browser or make closing a URL a data-erasure guarantee.

**Release proof.** Exercise [the direct root-path fixture](native-ingress-urls.md#proof-before-release), concurrent requests, cookie filtering, handoff replay, unapproved users, stale SHA, expiry during streams, guest protocol failure and denied shell access. With two PRs on one repo verify that a file, changed DB row and environment marker from the first guest cannot appear in the second. Prove the first guest is gone after teardown, including on a crash. Verify no direct host listener appears. Test real browsers and a consented private fixture separately from simulated GitHub or guest tests.

**B12 · Capacity, crash and check reporting.** One machine budget covers preparation, transfer, boot, active use and teardown across every account. Default to one concurrent guest until measured. The existing guest requests 4 GiB and two virtual CPUs. Reserve additional space for QEMU, the app bridge, transfer buffers, scratch storage and the host. Remeasure after removing guest Chromium. A configured limit is a ceiling, not a capacity claim. Record median and p95 startup, maximum resident memory, disk high-water mark and post-destruction usage for representative stacks before increasing it.

Reserve a durable launch record before creating external resources. Record run ID, repository ID, approved revisions, image digest, decision, actor, deadlines, guest identity and cleanup state. Exclude tokens, source, screenshots, URL queries and logs. Apply a finite retention period to completed records. Close admission and drain all streams first, destroy the verified guest and scratch storage, then release the slot. Keep an unresolved slot occupied until cleanup is proven.

Exercise two real accounts racing for one slot. Interrupt after reservation, after guest creation, after completion and during deletion. Verify suspend and physical reboot with the real review service, private test repository and consented browsers. Reconcile before issuing new capacity. Separate these results from simulated API, watchdog and guest-only reset tests. The dashboard must show distinct readiness for inbox access, sign-in, approval, trusted source, VM capability, available slots and optional check reporting.

**Optional GitHub reporting.** Ship the inbox and direct launch independently of write permission. Before enabling check writes, persist check intent and derive an external ID from the run. Test a lost create response against the approved fixture. Reconcile on repository, SHA, App and external ID before retry. Escalate ambiguity to the operator. A missing response never extends guest life or delays destruction.

## What one installation includes

| Capability | Runtime requirement | Degradation if unavailable |
| --- | --- | --- |
| Local HTTPS, dashboard, registry, supervision | Parcela and supported OS facilities. Link HTTP, TLS, SQLite and UI assets into the release. | Core must pass with no separate Caddy, OpenSSL executable, Node, Ruby, Python, `lsof`, `ps` or `curl` on PATH. Use a tiny fixture backend, independent of optional integrations. |
| Privileged provisioning and trust | Supported systemd Linux or launchd macOS and OS trust-store facilities. Document supported distributions, CPU targets and trust-store packages. | Refuse an unsupported installation before mutation. Trust can remain unconfigured with a clear diagnostic. |
| Project commands and VCS | Project runtimes and declared tools, Git or jj when needed, Docker for Compose | Report only the missing capability. A non-VCS native HTTP project must run without these tools. |
| LAN discovery | System Bonjour on macOS, Avahi daemon and client library on current Linux path | Disable LAN publication with an actionable error. Preserve local HTTPS. |
| Tailnet | Embedded device and authorized peers. Approved Service with MagicDNS and HTTPS, or verified wildcard DNS and operator certificate. | Explain the missing step. No host daemon, external proxy or automatic fallback. |
| GitHub | App configuration, repository authorization and existing reviewer-specific tooling where required | Leave reviews disabled without blocking development. Never silently use the host's personal GitHub login. |
| Private VM review | Supported Linux x86-64, KVM, QEMU, trusted guest image and documented Python and sandbox helpers | Refuse the review. Never run a PR on the host as fallback. |

Replace mandatory shell probes in [process inspection](../src/process.rs). Remove Caddy trust operations, download scripts and host binary checks. Eliminate optional shell-based update and telemetry calls from the normal launch path. Disable telemetry by default, including on clean replacement. Test a release build for unsolicited network activity during install, up and down with a network-free project. Preserve OS and package-manager ownership of updates.

## Verification and operating budgets

These are proposed gate thresholds, not measured performance. Validate against the same rig on v0.14 and the candidate. Record CPU, memory, OS, compiler, release profile, tested clients, fixture versions and raw counts. Change a threshold only by recording the measurement, tradeoff and review decision.

| ID | Reproducible acceptance test | Pass condition |
| --- | --- | --- |
| N1 | Build fresh Linux and macOS packages for x86-64 and arm64. Install on clean hosts without package managers on the core PATH. Launch, trust, restart, update, uninstall and reinstall. | One managed artifact. One identifiable service owner per role. No Caddy dependency or root-owned developer files. A policy rerun makes no changes. Verify no stale listeners or unsolicited trust. |
| N2 | Run the two-worktree fixture with a real Vite HMR app, Rails streaming, WebSocket, SSE and a persistent h2 client. Perform 100 B start/stop cycles. | Zero unexpected A disconnects, route misdeliveries, edge restarts or global reloads. Only B enters stopped state. Confirm a source edit updates a live browser without reconnecting. |
| N3 | Two actual OS users request the same app name. Test enrollment over an existing name or tenant suffix, conflicting claims, stale withdrawals, reused ports and agent replacement. | Deterministic stable origins. First valid registration survives. No misdelivery to a different owner or cross-account dashboard, logs, approvals or controls. Ordinary local app URLs and direct backend ports remain reachable by trusted local peers. |
| N4 | Freeze, kill and restart agent, issuer, edge and supervisor separately. Exercise forced shutdown, sleep, reboot and incomplete registry writes. | A silent owner loses visibility within five seconds plus one scheduling tick, at most six seconds in the fixture. After wake, no request before reconciliation. Healthy app PIDs survive edge-only restart. No inherited one-off grants. |
| N5 | Revoke one of two browser grants during WebSocket, SSE, upload and multiplexed HTTP/2 traffic. Race withdrawal with an upgrade. Retry a saved device cookie after restart and grant expiry. | New admissions stop before acknowledgment. Affected streams cancelled within two seconds under test load. Expired cookie grants require pairing again. No unrelated grant disconnects. A stale generation cannot cancel its successor. |
| N6 | Run two accounts. Give Alice a test quota of 32 active streams, hold them open and exceed the limit. Bob runs 10 requests/s with a persistent stream for 60 seconds. Repeat during route mutations and slow worker probes. | No Bob failures, lease loss or disconnects. Bob's p99 latency stays below twice his unloaded baseline plus 10 ms. Alice can always stop or revoke. Per-account usage returns to baseline after teardown. |
| N7 | Transfer a 256 MiB upload and download with slow clients. Cancel mid-stream. Measure 1,000 warmed loopback requests through the edge and directly against the app. | Peak incremental proxy RSS below 32 MiB for one transfer. Bounded queues, cancelled backend, no growing descriptor count. Proposed p95 added latency at most 5 ms on the reference host. |
| N8 | Verify TLS chains, wrong SNI and authority, issuer offline, expired binding, key rotation, identical leaf with a new intermediate, CA removal, unknown host and tenant isolation. | No certificate or route outside assignment. Healthy routes stay live. Fresh browsers and CLI clients validate only the intended trust. Verify behavior without relying on insecure TLS flags. |
| N9 | Start local and LAN without Tailscale. Enroll a disposable embedded device on a clean host, then on a host with its own identity. Exercise two accounts, unauthorized browsers, peer removal, device logout and restart. | One new device. No Service definitions for local runs. Test two Services on one node, absent approval, conflicting hosts, cross-Service requests, withdrawn advertisements and renewal. Repeat with wildcard DNS and zero Service registrations. Check denied requests, stream cancellation, mDNS withdrawal, persistent DNS and zero host daemon changes. No grants restored on reboot. |
| N10 | Exercise a private test PR, a second reviewer, changed head, access loss, a busy slot and hard reset. Run with read-only permissions. | No execution on open. Confirmed revision only. A fresh direct HTTPS root on a separate site with no shell or routable guest. Terminate requests and streams on revocation. Verify guest destruction. Test reconciliation separately if Checks write is enabled. |
| N11 | Interrupt clean replacement and installation at each durable write. Include occupied ports, stale jobs, two user roots, unrelated Caddy, mismatched agent and an old user binary. | Repeating the plan identifies remaining steps. No source loss, forced ownership change, unapproved sharing, silent version fallback or unrelated listener modifications. |
| N12 | On headless Tower pair a Mac, end SSH, cold boot with no login, reopen alongside the Mac dashboard and operate one stopped workspace. Race a second account, wrong code, expired pairing, copied link, synced credential on a different peer, agent failure, certificate renewal and revocation. | One device FQDN and no tunnel, custom DNS or Service definition needed for the dashboard. No restored app, share or session. No credentials or project data across accounts. UI works on fresh authentication and closes streams on revocation. |

### Implementation seams

| Existing area | Keep | Replace |
| --- | --- | --- |
| [Owner and registry](../docs/app/views/pages/architecture.html.md#ownership) | Project parsing, service graphs, readiness, private SQLite, ownership locks and safe recovery | File-based proxy synchronization with explicit publication and withdrawal messages |
| [Proxy routes](../src/proxy/router.rs) | Naming, port ownership evidence, expiry policy and tests | Rendered Caddy JSON and reloads with typed listener, route and grant snapshots |
| [Proxy management](../src/proxy/mod.rs) | Diagnostics and user-facing trust controls | Caddy process and admin integration with machine enrollment and native identity management |
| [Dashboard](../src/proxy/dashboard.rs) | Local actions, static UI and per-account authorization | Proxy-supplied request metadata with a checked account-channel context |
| [Sharing](../src/share.rs) | Transport planning, consent and cleanup | Per-account port bridges and LAN relay dispatch with machine policy and listener assignments |
| [Process checks](../src/process.rs) | Birth identity, lease ownership and safe refusal | Shell inspection dependencies with platform adapters |

**CI must prove execution.** The [reference tests](../tests/proxy.rs) now require Caddy. Port [check-live](../scripts/check-live) and the device, account and review fixtures. Require named case counts and report which host capabilities were missing. Run the native job where invoking `caddy` fails the job. A skipped platform is unverified. Store redacted reports per release target. Keep a separate comparison fixture for v0.14 while developing, then retire it from mandatory release dependencies.

**Diagnostics.** `status --json` and the dashboard expose account alias, workspace, generation, service, URL, transport, admission, grant expiry, route state, reason, observed time and remote verification status. `doctor` checks machine version, enrollment, protocol compatibility, listener and issuer health, agent handshake, listener evidence and provider dependencies. Retain explicit reasons such as `name_conflict`, `account_disabled`, `lease_expired`, `binding_changed`, `certificate_invalid`, `renewal_pending`, `quota_exceeded` and `publisher_failed`. Include a suggested owner or operator action. Never expose tokens, query strings, raw headers, session cookies, private keys or another account's project inventory.

**Go or no-go.** The native core, mandatory protocol cases and both OS installation paths must pass before replacement. A failed optional integration must be disabled and its support status disclosed. Do not remove a working transport from a supported deployment until its replacement has passed there. Keep production on the last verified release if these criteria fail. Do not introduce a second runtime routing architecture.
