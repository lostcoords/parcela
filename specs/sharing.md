# Sharing worktrees on a multi-user host

**Implemented in source · 18 December 2026 · PARC-95, PARC-89, PARC-93, PARC-94, PARC-87.**

See [shared machines](../docs/app/views/pages/shared-machines.html.md) for setup,
[architecture](../docs/app/views/pages/architecture.html.md) for process ownership
and [team previews](../examples/pr-review/team-previews.md) for reviewer admission.
The Tower cutover below is a separate operation. Nothing in this change
provisions a Service, modifies DNS, enables a team viewer or opens a LAN port.

[Routes](#where-requests-go) · [Settings](#configuration-and-consent) ·
[Tailnet](#account-services-parc-89) · [LAN](#lan-names-and-approvals-parc-93) ·
[Relay](#optional-shared-lan-relay-parc-94) · [Runtime](#runtime-contract) ·
[Acceptance tests](#acceptance-matrix) · [Migration](#tower-migration-runbook)

## Decision

Keep one Parcela server and one Caddy per active OS account. A worktree adds a
supervisor and app routes. Creating a branch must never require a privileged
operation, DNS change, new certificate for a custom domain or tailnet policy edit.

- **Private development** uses loopback. It works with no relay, domain, DNS provider or Tailscale installation.
- **Occasional tailnet sharing** uses the existing `--tailscale` path. One node name, a free HTTPS port per HTTP endpoint.
- **Stable tailnet URLs** use one Tailscale Service per participating account. One wildcard and one virtual IP cover all that account's explicitly shared apps. Only operators configure these resources.
- **LAN sharing** uses mDNS and browser approval. Keep the unprivileged port option. Offer an optional shared Linux relay for HTTPS on 443 when accounts share a LAN IP.
- **Team reviews** have a separate audience and execution boundary. Reserve a separate Service for the authenticated viewer. A PR never becomes a route on a developer's account by default.

A **Service** here means a Tailscale destination with a virtual IP (TailVIP).
An app service is a process from `parcela.yaml`. Only HTTP endpoints get URLs.
The unit for network policy is the audience. If two apps need different
audiences, enforce app authorization or separate them behind different policy
boundaries. One grant to the account Service reaches every published host on it.

Keep a separate Tailscale node optional. It makes sense when an account
needs its own outbound identity or device lifecycle. A single Service per
worktree would multiply provisioning and cleanup with every branch. Avoid
path-prefix routing because applications expect to own the origin root.

### What the developer sees

Alice and Bob each have `shop` checked out. Alice opens a `gallery` worktree.
The following are independent examples of explicitly enabled routes. The
installation uses unprivileged local ports 1443 and 1444.

| Run | On the host | On the LAN with the relay | Via its account Service |
| --- | --- | --- | --- |
| Alice, primary | `shop.localhost:1443` | `shop-alice.local` | `shop.alice.dev.example.com` |
| Alice, API | `api-shop.localhost:1443` | `api-shop-alice.local` | `api-shop.alice.dev.example.com` |
| Alice, preview | `gallery-shop.localhost:1443` | `gallery-shop-alice.local` | `gallery-shop.alice.dev.example.com` |
| Bob, primary | `shop.localhost:1444` | `shop-bob.local` | `shop.bob.dev.example.com` |

All URLs use HTTPS. Without the LAN relay, keep the account port on the LAN
URL. Without an account alias, preserve solo `shop.local:1443`. Machine-local
names on different ports can share cookies. Use separate browser profiles
when operating multiple accounts on the same machine.

## Where requests go

### Existing shared domains and the proposed replacement

Today a single host IP on 443 requires hostname dispatch. An infrastructure
Caddy terminates TLS and sends HTTP to the selected account. This remains
supported for installations with a single shared IP. Tower can remove that
dependency from Parcela by changing the **destination IP per account**.
The operating system still runs just one Tailscale daemon.

```mermaid
flowchart LR
  subgraph Current
    M["Tailnet browser"] -->|"Both wildcards, host IP:443"| F["Infrastructure Caddy, TLS"]
    F -->|"Host A, HTTP 127.0.0.1:1480"| A["Alice Caddy"]
    F -->|"Host B, HTTP 127.0.0.1:1481"| B["Bob Caddy"]
  end
  subgraph Proposed
    N["Tailnet browser"] -->|"Alice wildcard, VIP A:443"| VA["Service A"]
    N -->|"Bob wildcard, VIP B:443"| VB["Service B"]
    VA -->|"Raw TCP 127.0.0.1:24443"| TA["Alice Caddy, TLS"]
    VB -->|"Raw TCP 127.0.0.1:24444"| TB["Bob Caddy, TLS"]
    TA -->|"HTTP, leased port"| AA["Alice shop"]
    TA -->|"HTTP, different port"| AG["Alice gallery"]
    TB -->|"HTTP, leased port"| BB["Bob shop"]
  end
```

The proposed high ports are examples. They bind **only to loopback** and
receive encrypted domain traffic. They never point to the normal local HTTPS
ports. No shared listener accepts a dashboard, Caddy admin or owner-control route.

### LAN, local and temporary access

```mermaid
flowchart LR
  L["LAN browser"] -->|"mDNS on selected link"| D["Account name publishers"]
  L -->|"HTTPS, LAN IP:443"| R["Optional shared SNI relay"]
  R -->|"shop-alice.local, private TLS socket"| LA["Alice LAN routes and device gate"]
  R -->|"shop-bob.local, private TLS socket"| LB["Bob LAN routes and device gate"]
  L -.->|"Alternative, LAN IP:1443"| LA
  LA -->|"Approved browser"| A["Alice app"]
  LB -->|"Approved browser"| B["Bob app"]
  T["Tailnet browser"] -->|"Node HTTPS port"| S["Temporary Serve"]
  S -->|"Per-run Unix socket"| C["Alice Serve route"]
  C --> A
  H["Host browser"] -->|"Loopback:1443"| P["Alice local routes"]
  P --> A
  P -->|"Dashboard name, private socket"| U["Alice dashboard"]
```

The three Alice route sets belong to the same account Caddy. The dashed LAN
path is an alternative to the relay, never a parallel bypass. mDNS resolves a
name to an address. It carries no application traffic or authorization.
No route forwards to the other account's private listener.

### Ownership and trust

| Owner | Resources and authority | Lifetime |
| --- | --- | --- |
| Host administrator | Shared binaries, port assignments, optional relay units and alias table | Machine |
| Tailnet and DNS operators | Service definitions, host authorization, grants, wildcard records, certificate issuance and renewal | Account enrollment |
| OS account | Local CA, host settings, registry, browser approvals, Caddy and server, private sockets | Account |
| Environment owner | Checkout, selected transports, leased ports, child processes, mDNS and temporary Serve publishers | One run generation |
| Application | User sign-in, data access, write permissions, allowed origins | Application policy |

Assume trusted local colleagues. Loopback is reachable by other local users.
Anyone able to execute code as Alice can read Alice's configuration and
accessible keys. These boundaries do not sandbox a malicious checkout.
Keep untrusted PRs in [disposable guests](../examples/pr-review/README.md).

## Configuration and consent

The current `up`, `restart`, `sharing`, `status`, `devices` and `doctor`
commands remain the everyday interface. No new per-worktree flags are needed.

```sh
parcela up --detach --no-share
parcela up --detach --lan
parcela up --detach --tailscale
parcela up --detach --domain alice.dev.example.com
parcela up --detach --lan --domain alice.dev.example.com
```

Each line is a separate start example. Use `restart --detach` with the intended
flags to change a running environment's selection. `--tailscale` always means
temporary Serve. Combining it with `--domain` creates two access paths with
independent policies. Warn when this would bypass domain pairing.

**Proposed host settings** in Alice's `~/.config/parcela/config.yaml` after
operator enrollment. This example enables no automatic sharing.

```yaml
proxy:
  port: 1443
sharing:
  service: /etc/parcela/services/alice.json
  pair_domains: true
  lan_alias: alice
  lan_relay: true
```

| Key | Meaning when set | Default |
| --- | --- | --- |
| `sharing.service` | Absolute path to the operator's Service binding below. Selects how a requested domain is served. | Absent, use existing HTTP bridge |
| `sharing.lan_alias` | Stable final token on all LAN names for this account | Absent, use existing solo name |
| `sharing.lan_relay` | Require a matching shared relay for LAN sharing | `false` |
| `sharing.pair_domains` | Require browser approval on every selected domain route | Existing default `false`. Recommend `true` for sensitive apps |
| `sharing.domains`, `sharing.lan`, `sharing.tailscale` | Explicit account defaults for primary checkouts | Empty or off |
| `sharing.previews` | Extend saved defaults to preview checkouts | `false` |

Support `config set`, `get`, `unset`, validation and JSON inspection for the
new keys. The account may opt in to automatic domain sharing separately with
`parcela config add sharing.domains alice.dev.example.com`. Enrollment alone
never changes the set of selected transports.

For a LAN-only setup, omit `sharing.service`. For Tailscale only, omit the
LAN keys. Removing enrollment first withdraws its live routes. Never turn
a formerly enrolled suffix into a plaintext bridge through an implicit
restart. Require clearing conflicting saved defaults before removing the
binding and selecting an alternative explicitly.

1. `--no-share` selects local only. Reject combinations with positive sharing flags. Never require a healthy external binding to start locally.
2. Preserve current flag and environment precedence. An explicit positive request selects the complete set, with host restrictions for each selected transport. Otherwise apply eligible account defaults. Never accept sharing permission from the project.
3. A configured Service accepts exactly its one suffix in v1. Reject an unmatched domain, multiple suffixes, a prefix, nested tenant hosts or `--domain-port` / `sharing.domain_port` in this mode. Explain how to choose the legacy bridge explicitly by removing the binding. Never silently downgrade.
4. `--lan-ip` selects the private address. Shared relay mode requires an alias and a matching relay on that exact interface address. A requested but missing relay does not open an alternate LAN port.
5. A plain restart preserves the previous selection and may tighten pairing. Autostart restores at most the saved exposure. A changed binding, alias, delivery mode, interface or wider policy requires explicit re-selection. Renewing a certificate for the same binding is routine. No saved local-only run acquires a share.
6. A request for a stopped URL must never execute code. Preserve the authenticated CLI bookmark flow and its separate confirmation. A shared miss may return a static unavailable response. A dead listener may simply refuse the connection.


## Account Services PARC-89

### One-time provisioning

The operator creates a [Tailscale Service](https://tailscale.com/docs/features/tailscale-services)
for TCP 443, authorizes the intended host to advertise it and separately grants
viewer devices access. Audit effective grants, including broad existing rules.
Use a single backend host while the environment state lives on one machine.
Point `*.alice.dev.example.com` at its TailVIP using DNS-only records. Publish
an AAAA record only after verifying that path. Split DNS is optional.

Configure [raw TCP forwarding](https://tailscale.com/docs/reference/tailscale-cli/serve)
from the Service's 443 to `127.0.0.1:24443`. Use `--tcp`, never
`--tls-terminated-tcp`, HTTPS termination or Funnel. This path carries TLS to
Caddy. HTTP/3, plaintext port 80 and redirects are outside v1. A Service IP
accepts inbound connections. Outbound traffic still uses the host's identity.

Provision a root-owned, non-user-writable binding with a separate cert directory
per account. Example Linux operator file with sample UID and port values follows.

```json
{
  "version": 1,
  "uid": 1001,
  "service": "svc:parcela-alice",
  "domain": "alice.dev.example.com",
  "tls_port": 24443,
  "certificate": "/etc/parcela/certs/alice/fullchain.pem",
  "private_key": "/etc/parcela/certs/alice/key.pem"
}
```

- Validate version, UID against effective user, canonical DNS suffix, Service name and distinct unprivileged port. Pin the address to IPv4 loopback. Reject duplicate ownership and conflicts with local, backend and bridge listeners. Reserve fixed listener ports from dynamic allocation.
- The operator obtains a publicly trusted wildcard via DNS-01. Keep zone credentials out of accounts. Deliver only the matching chain and private key with access limited to the operator and intended Caddy account. Check ownership, permissions and regular files without following untrusted links. Never import this key into the local CA.
- The server validates the key pair, validity, chain and exact wildcard scope before loading. Use a certificate selection policy specific to this listener. Disable automatic issuance and local CA fallback on it. Never store key material in SQLite, CLI output, Caddy request logs or diagnostics.
- Renew outside Parcela. Replace files atomically, validate the pair together, reload Caddy and verify the served fingerprint using SNI. Retry partial rotations, continue using the last valid pair only while valid and authorized, report failure and withdraw at expiry. Explicit binding revocation closes the listener immediately on reconciliation. Test renewal with unchanged paths.
- The persistent Service and DNS survive `down`. Close a domain listener with no active routes. Another user who grabs the vacant port must have no valid certificate for that name. Never serve cleartext there. Report a bind conflict and require intervention. Share the machine only with trusted peers.

### Account routing

Route on a dedicated HTTPS server. Set explicit TLS connection policies and
[Caddy strict SNI matching](https://caddyserver.com/docs/caddyfile/options#strict-sni-host).
Accept only a single DNS label under the configured suffix. Canonicalize ASCII
case and the optional default port. Reject malformed or conflicting authorities,
unknown names, unexpected ports and missing SNI. A valid wildcard certificate
alone grants no route. Check HTTP/1 Host and HTTP/2 authority **per request**,
including reused connections. Mismatch returns 421 or fails the handshake.
Never forward unrecognized authorities to a default app. Do not announce
HTTP/3 on these TCP-only paths.

Use the existing domain pairing gate, read-only widget and lease rules. Never
inherit the bridge's trusted-loopback proxy settings. Drop caller-provided
forwarding, Tailscale identity and internal Parcela headers. Set canonical
Host, original HTTPS scheme and authority from verified route data. A raw
forwarder cannot establish visitor identity. Treat client IP as unavailable.
Test cookies, redirects, allowed hosts, WebSocket upgrades and hot reload.

The CLI does not provision Services, edit DNS, request credentials or adopt an
existing Serve entry. Successful local TLS checks establish local routing only.
Report remote DNS, tailnet grants and client reachability as unverified until
probed from that network. An external operator owns drift detection and repair.

## LAN names and approvals PARC-93

Build one immutable LAN hostname per HTTP endpoint before generating allowed
hosts, URLs, mDNS, certificate subjects, device requests or Caddy routes. All
consumers use the recorded value. Names derive from the final registered
endpoint, including its service and worktree label.

- Restrict a shared alias to `[a-z][a-z0-9]{0,19}`. Reserve it once per host and UID. A single token lets the relay read the final hyphen-delimited token unambiguously. Do not derive it from a caller-supplied username.
- Strip `.localhost`, append `-<alias>` when configured and add `.local`. If the resulting label exceeds 63 ASCII bytes, truncate only the endpoint, trim a trailing hyphen and append `-<12 lowercase hex digits of SHA-256>-<alias>`. Hash the complete unshortened label. Preserve the original environment name. Reject invalid or ambiguous labels.
- Reject duplicate aliases in operator configuration. Within a listener, quarantine both conflicting claims. Check mDNS publication on the selected interface, including conflicts with other machines. Never publish an automatically renamed host. If uniqueness cannot be confirmed, withdraw the affected name and show a conflict with a suggested alternate alias. Never rename a running URL or switch networks automatically.
- Partition LAN listeners, certificate routes, mDNS publishers and routes by interface and address. Use an interface-scoped publisher with conflict feedback. Confirm the Linux Avahi and macOS Bonjour paths in the platform tests. Disable scoped publication on unsupported platforms instead of announcing on all interfaces.
- Recheck interface identity and address before launch and during renewal. On loss, withdraw discovery and routes. Require re-selection for a different interface or address. mDNS needs a reachable local link. A guest Wi-Fi network that blocks peer traffic or multicast may prevent access.

**Authorization.** LAN always requires browser approval. Keep the existing
certificate download and fingerprint paths available before pairing, scoped to
the exact live LAN host. Verify the fingerprint out of band. No implicit CA
trust. A waiting page can request access. Other unauthorized requests, including
upgrades, receive no app content. Denial removes a pending request. Revocation
blocks subsequent requests and upgrades. Existing streams may remain open
until disconnected or the environment stops. State that limitation in the UI.

Bind new LAN grants to the account's private store, exact canonical host,
environment ID, endpoint and LAN access mode. Preserve a LAN grant across
restarts only when this identity is unchanged. Drop legacy hostname-only grants
on migration and explain the need to pair again. Domain grants remain separate,
bound to host, environment and generation, expiring within 12 hours or restart.
Use host-only secure cookies, store only hashes, remove approval cookies before
forwarding and prevent upstream responses from replacing reserved cookies.
The dashboard must identify the target account, host, app and device request ID.
Never trust a client-supplied IP as proof of identity.

## Optional shared LAN relay PARC-94

Linux with systemd first. The current loopback relay targets one account.
The current `relay install --lan` redirect uses macOS packet filtering for one
target. Preserve both. Neither performs shared SNI dispatch. Keep explicit LAN
ports on platforms without the new relay.

### Operator contract

Commands for a root-owned configuration. Installation and
removal require explicit operator action through Parcela's relay commands.

```sh
parcela relay install --shared-lan /etc/parcela/lan.json
parcela relay status
parcela relay uninstall --shared-lan
```

```json
{
  "version": 1,
  "interface": "enp1s0",
  "address": "192.168.1.40",
  "accounts": [
    { "uid": 1001, "alias": "alice" },
    { "uid": 1002, "alias": "bob" }
  ]
}
```

Validate that the interface currently holds that private IPv4 address, every
UID exists, and both aliases and UIDs are unique. Use one binding per host in
v1. Refuse overlap with an existing redirect, another relay or an occupied
listener. Never take over a wildcard bind. Leave unrelated loopback relays
and firewall rules alone. Reject incompatible flags. Ordinary `up` cannot
install, modify or start a system service outside an existing socket activation.

### Connection and failure contract

1. systemd owns the exact LAN address on TCP 443, constrained to the chosen interface. No `0.0.0.0`, port 80, UDP, public high port or additional interfaces. The dispatcher runs under a dedicated unprivileged identity. It cannot load project files, execute commands, read certificates or call dashboard/admin sockets.
2. Use a maintained TLS ClientHello parser. Bound buffered handshake bytes to 64 KiB per connection, time to first complete ClientHello to five seconds and concurrent pending handshakes to 128. Handle fragmented records. Reject non-TLS, absent or ambiguous SNI, unknown aliases and wrong suffixes without a default backend. Forward the original bytes exactly once and stream both directions with backpressure.
3. Resolve the final token only through the operator map. Derive a fixed account Unix socket from provisioned UID and binding, never from user input. Use an administrator-owned parent and per-UID directories with restricted traversal. Allow only the account to create the socket and only the dispatcher and account to connect. Verify peer UID with `SO_PEERCRED` before sending bytes. Reject substituted paths or unexpected owners. Clear stale sockets only after checking ownership and liveness.
4. Account Caddy owns TLS on that LAN-only socket. It accepts only exact enrolled LAN names, the selected interface's live routes and the proper device gate. The alias selects a socket, never an app. Enforce SNI and request authority agreement as for account Services. A missing route cannot fall through to localhost. No certificate keys enter the dispatcher.
5. The account server checks the installed map and bound relay version, UID, alias, address and socket readiness before announcing names. Expose only read-only relay status via systemd and operator files. Probe the selected route through the relay in the integration suite. A disabled relay or stale binding withdraws announcements and produces a repair hint. Never open the direct high port to compensate.
6. Stop accepting traffic on interface loss or operator removal. Drain or close owned connections, remove only owned units and runtime paths and preserve account data. Coordinate map changes with the affected accounts. Never reuse a removed alias for another UID while grants or publications remain valid.

Prove TLS termination on Caddy Unix listeners, systemd interface binding,
peer credential checks and reliable mDNS withdrawal in disposable Linux VMs
before enabling this mode. If a supported configuration cannot enforce those
boundaries, keep the mode unavailable on that platform.


## Runtime contract

Resolve intent once, then publish each endpoint independently. Use a tagged
delivery type for `lan_direct`, `lan_relay`, `serve`, `domain_http` and
`domain_tls`. Persist the transport, binding identity, account, interface where
relevant, exact hostname and authority, endpoint, environment ID, generation
and approval policy. Persist no certificate bytes, secrets or dashboard tickets.
Binding identity includes the assigned UID, suffix or alias, listener, Service
name and version. A certificate refresh does not change route identity.

```mermaid
stateDiagram-v2
  [*] --> Requested
  Requested --> Unavailable : policy or binding fails
  Requested --> Prepared : identity reserved
  Prepared --> Published : ready and locally verified
  Prepared --> Unavailable : listener or publisher fails
  Published --> Unavailable : lease lost or conflict
  Unavailable --> Prepared : same authorized binding recovers
  Published --> Withdrawn : stop or selection removed
  Prepared --> Withdrawn : cancelled
  Unavailable --> Withdrawn : stop
  Withdrawn --> [*]
```

- Reject contradictory requests before starting hooks or altering a healthy run. A runtime failure affects only that binding. Keep local HTTPS and unrelated routes healthy. Explicitly report partial success. A working local app does not prove successful sharing.
- Reserve by transport, listener identity and canonical host, checking physical bind conflicts across transports. Recheck after loading. Keep both claims unavailable on ambiguous ownership. Publish only after app readiness, Caddy acceptance, a current lease and the corresponding publisher or relay checks. Never rely on the first domain's port for the whole run.
- Keep one-second route renewal and five-second expiry. Check leases before the app, widget, approval and LAN certificate paths can answer. On lease loss stop admitting new requests and withdraw discovery as soon as the publisher can act. Cached DNS answers must not confer access. Never promise instantaneous termination of existing streams.
- On `down`, prevent new requests before tearing down children. Stop only the run's mDNS and temporary Serve publishers. Never delete account DNS, Service advertisements, other users' routes, data or CA state. When a proxy restarts, reconstruct routes from matching live owners and saved grants. A late update from an old generation cannot replace a new owner.
- Retry transient listener errors using the existing reconciliation interval. Require operator or user correction for policy, identity and ownership mismatches. Never substitute a broader transport or another port behind a saved bookmark.

### CLI and dashboard

`parcela sharing` previews intent and its source without starting a service.
`parcela status` reports observed routes. Keep `shared` limited to locally
published URLs. Extend status with a per-endpoint `routes` array. Example
entry for an unavailable LAN publication follows.

```json
{
  "transport": "lan_relay",
  "authority": "shop-alice.local",
  "state": "unavailable",
  "reason": "relay_missing",
  "approval": "required",
  "reachability": "unverified"
}
```

Use stable reason codes for at least `binding_changed`, `alias_conflict`,
`interface_missing`, `mdns_conflict`, `publisher_failed`, `port_in_use`,
`relay_missing`, `certificate_invalid`, `route_conflict` and `lease_expired`.
Keep configuration errors separate from failures of a running application.
`doctor` explains the cause, who owns the fix and the next safe action. Never
request credentials in output or claim that a grant was tested from localhost.

The local dashboard's Routes view shows account, project, worktree, endpoint,
transport, audience, approval policy and actual URL. Distinguish locally
verified from remotely tested. Copy only published URLs. Surface a separate
warning for any unpaired path to an otherwise paired app. Keep pending device
requests separate from approvals. Offer approve, deny and revoke with target
scope and expiry shown. Changes to defaults preview affected future runs and
require explicit confirmation before changing live exposure. Remote widgets
stay read-only. Never expose inventory, logs, controls, credentials or one-time
sign-in URLs through a shared app.

### Implementation boundaries

| Code | Required change |
| --- | --- |
| `src/state/host.rs`, `src/share.rs` | Validate settings, separate permission from delivery, plan persisted names and binding identities, update allowed hosts, URLs and publishers |
| `src/proxy/router.rs` and `src/proxy/router/` | Separate listener tables by transport and address, enforce TLS policies and gates, preserve healthy listeners on a failed reload |
| `src/proxy/daemon.rs`, owner publication and session storage | Version the saved plan and control protocol, reconcile changes, fence stale owner writes |
| `src/proxy/relay.rs` and `src/proxy/frontdoor.rs` | Keep existing relays isolated, add explicit Linux shared installation, status, dispatch and removal |
| `src/proxy/devices.rs` and `src/proxy/dashboard/` | Scope grants and denials, migrate legacy state and report route health |
| `src/cli/`, `scripts/check-sharing` and `scripts/check-relay-vm` | CLI and JSON contract, operator diagnostics, isolated integration and failure tests |

**Upgrade gate.** From protocol 15, owners record generation-bound intent
in the private registry. They request reconciliation through `route-refresh.sock`.
Only the account server renders and writes the configuration through
`account-admin.sock`. Older owners could write whole configurations to the
old socket. With older HTTP owners running, refresh refuses to proceed.
Run `parcela down` in each affected checkout, run `parcela server refresh`
once and start each checkout again with its desired sharing selection.
Old HTTP records never imply consent to TLS ingress. Re-pair browsers that
only had hostname-based LAN grants.

## Delivery and verification

The following increments can ship separately. Each must include its CLI help,
examples, support matrix, operator diagnostics and tests. Update the current
[architecture](../docs/app/views/pages/architecture.html.md), shared-machine
guide and Parcela agent skill only when the behavior is available.

1. **PARC-95.** Implement route identity, server-only publication, generation checks, per-listener health and status. Prove old owners cannot load an unsafe configuration. Preserve solo loopback, existing bridge and temporary Serve.
2. **PARC-89.** Prove dedicated domain TLS with a disposable pair of accounts and certificates. Then run a separately authorized test with two actual Services, allowed and denied clients and nonproduction DNS. No production switch is part of the proof.
3. **PARC-93.** Add scoped LAN names, mDNS conflict handling and grant migration. This can proceed alongside PARC-89 after the common contract. Ship explicit ports first.
4. **PARC-94.** After PARC-93, implement the shared Linux relay. Verify installation, restart and complete removal on a clean VM. Retain the existing macOS redirect and explicit ports.
5. **PARC-87.** Separate follow-up for [team previews](../examples/pr-review/team-previews.md). A dedicated team identity can poll allowlisted repositories over outbound HTTPS. Require independent approval for the exact revision, explicit launch, repository-authorized viewer sessions and a fresh offline VM. Keep app and browser inside the guest. The viewer exchanges input and frames. Never make a developer dashboard or guest web server the team Service target.

### Acceptance matrix

Use isolated state, explicit test ports and `PARCELA_NO_TRUST=1` for terminal
tests. Use disposable VMs for system listeners, real interface changes and
relay installation. Do not change trust, DNS or external grants in routine CI.
Record the OS, Caddy and Tailscale versions with each integration result.

| ID | Exercise | Required observation |
| --- | --- | --- |
| A1 | Clean host, watcher-only app, private HTTP app, saved defaults, explicit selection and `--no-share` | No unexpected sockets, announcements, system changes or network dependencies. Preview defaults remain off. |
| A2 | Two accounts, identical projects, multiple services, two worktrees each | Unique URLs and correct response marker for every combination. Branch creation and deletion leave Service count, DNS and policy unchanged. |
| A3 | Same alias, long labels, renamed or conflicting mDNS publication, two interfaces | Stable bounded names. No cross-interface route, certificate disclosure or silent rename. Collision leaves unrelated endpoints intact. |
| A4 | Unapproved, denied, approved and revoked browsers, reused hostname, new generation | Only intended requests pass. No grant transfer to another checkout. Verify domain expiry, LAN persistence and no reserved cookie leakage. |
| A5 | Wrong SNI, Host, HTTP/2 authority or port, forged forwarding headers, direct dashboard path | No unintended upstream hit. Verify 421 or refusal, blocked control paths and HTTP/2 connection reuse. |
| A6 | Valid, mismatched, expired, replaced and revoked certificate material | No local CA fallback. Valid rotation changes served leaf without restarting the app. Expiry withdraws only the affected listener. |
| A7 | Relay handshakes split across reads, no SNI, slow or oversized input, wrong peer UID, unavailable port | Bounded failure without default backend or port takeover. No dashboard or alternate LAN high port reachable. |
| A8 | Kill owner, proxy, relay and publisher separately, then reboot and change interface | Lease expires, no stale app content. Only intended bindings return. Recheck after stopped and running sessions, including a stale owner publishing late. |
| A9 | Combined LAN, Serve and domain run, followed by `down` and a second `down` | mDNS names and temporary Serve entries disappear. Permanent Service, other account, unrelated shares and app data survive. |
| A10 | Two authorized test Services with separate grants and two client identities | Each allowed client loads its own marker. Denied clients cannot connect. Confirm DNS, TLS chain, WebSockets and HMR from another device. |
| A11 | Old CLI, saved HTTP route, changed alias, removed binding, disabled relay | No involuntary migration, fallback, leaked HTTP bridge or overwritten new configuration. Private apps continue to work. |
| A12 | Stopped shared URL, dashboard session and unrelated PR event | No launch on GET, dashboard cookie disclosure or automatic PR execution. The CLI bookmark path still requires confirmation. |

Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test` and `scripts/check` for implementation changes. Extend isolated
sharing and relay suites for A1–A12. Record real two-device and power-cycle
checks separately from simulated results, including work tracked by PARC-17
and PARC-18.

### Verification record

- On Arch Linux 7.2.11 with Caddy 2.11.9, exercise paired LAN and domain access,
  lease expiry, approval revocation, independent accounts and cleanup using
  `scripts/check-sharing` and `scripts/check-accounts`. The Tailscale 1.104.2
  CLI talks to a local Serve test peer. No real tailnet policy is involved.
- `scripts/check-relay-vm` with the optional signed Avahi packages tests
  installation, two UIDs, TLS over account sockets, approval, Caddy death,
  withdrawal and removal in an offline Arch VM. The client uses a private
  virtual interface. Avahi resolution runs in the guest on the server side.
- The Caddy Service test uses disposable test certificates, exact host and
  authority checks, a second host and a real reload at unchanged paths.
  The test trust store is private to the process. This does not verify
  public issuance, DNS or externally enforced grants.
- `scripts/check-review-capture` runs the app and Chromium in a real offline
  guest against simulated GitHub responses. Keep the team viewer disabled
  until its live GitHub sign-in, revocation and check reporting are verified.
- **Still requires operator verification.** A10, physical two-device discovery
  on Linux and macOS, power cycles and external certificate renewal. Passing
  the automated checks does not complete this runbook.

### Tower migration runbook

Only after A1–A12 and operator authorization. Keep machine-specific addresses,
account assignments and secret paths in infrastructure configuration.

1. Inventory active worktrees, DNS TTLs, grants, bridge ports, legacy owners and every unrelated site. Record which account permits primary sharing. Preserve the other account's opt-out.
2. Pin a compatible shared release, provision two account Services and separate wildcard certificates, then verify grants, renewal and routing on disposable test names. Confirm local dashboards remain private.
3. Migrate one account at a time. Plan for a short outage. Suspend its previous wildcard handler and plain HTTP bridge **before** enabling the new audience. Do not leave old-IP access during DNS propagation. Update the wildcard record, select the new binding and explicitly restart only intended shares.
4. Verify each hostname from allowed and denied devices. Test against the former IP with the old hostname and SNI. Confirm no path to the app or dashboard through that address. Repeat for the other account without enabling automatic sharing for it.
5. Remove obsolete wildcard redirects, routes and unused domain credentials from the front proxy. Preserve unrelated staging, ComfyUI, Rex, SSH and existing tailnet Serve entries. Remove the front proxy only on hosts with no remaining dependents.
6. On a failed check, withdraw the affected publication and keep local work usable. Require an operator decision before re-enabling an earlier entry. LAN relay installation is independent of the tailnet migration.

