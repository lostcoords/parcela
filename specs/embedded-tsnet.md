# Embedded tailnet transport

[PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101) · [Gate E](native-ingress.md#delivery-and-release-gates) · [Acceptance contract](native-ingress-contract.md#embedded-tailnet-transport)

**Decision.** Keep a single userspace Tailscale device behind the [Rust edge interface](../transport/tsnet/lib.rs). The isolated crate links a pinned Go archive. The installed process needs no Go toolchain, host daemon socket, second SDK or external forwarder. Local development must never start this device.

**Status.** The optional Linux `native-tailnet` build supports [device enrollment](native-tailnet-enrollment.md) and [private access](native-private-access.md). Passing the isolated fixture does not pass N9 or N12.

## Transport boundary

```mermaid
flowchart LR
  Browser[Private peer] -->|Device IP · TCP 443| Device[One userspace device]
  Browser -->|Service VIP · TCP 443| Device
  Device -->|Original addresses| Peer[Embedded peer lookup]
  Peer -->|Stable peer and user IDs| Edge[Rust edge]
  Device -->|Encrypted stream over private socket pair| Edge
  Edge -->|Exact SNI and authority| Gate[Policy, lease and browser grant]
  Gate --> App[Selected account endpoint]
```

The operator assigns one dedicated unprivileged identity, a private directory and a random device name. The enrollment call accepts a one-use device auth key from a protected caller. It opens no application listener. The operator verifies and pins the observed tailnet ID, node ID, FQDN and addresses. A saved record lets the operator inspect a lost reply offline. A file alone grants no account or browser permission.

A directory lock serializes access. Reopening requires an existing marked store, matching enrollment, protected ancestors and intact machine and node keys. Recovery clears stale Service advertisements before connecting. The node refuses ambient login credentials and alternate control URLs. Other host identities stay separate. A new registration requires an empty directory. A partial enrollment that left keys but no complete record requires operator reconciliation.

The adapter binds exact virtual addresses only. For each stream it checks the original source, destination and the embedded client's [WhoIsForIP](https://github.com/tailscale/tailscale/blob/v1.106.7/client/local/local.go#L386). Unidentified, tagged, shared, expired and mismatched client identities are refused. The Rust caller receives identity metadata separately from a raw encrypted byte stream. The edge must check the listener, SNI, ALPN, authority, binding, current policy and browser grant before delivering traffic. No application header can supply peer identity.

The adapter subscribes to peer changes before accepting connections and also polls active peer and device evidence once per second. It tracks up to 4,096 admitted app peers, retaining a peer for at most 12 hours of inactivity. Removal, a failed live lookup or loss of the verified node, user, key or address set cancels its streams and ends that app peer's incarnation, even with no open browser connection. Losing the subscription stops the device.

Loss of a Service approval or its HTTPS eligibility cancels that publication. Loss of the device cancels all its streams. With the dashboard enabled, losing MagicDNS or dashboard HTTPS eligibility stops the entire optional device. The transport cannot distinguish the dashboard from custom-domain traffic on the same encrypted device listener. A domains-only installation with the dashboard disabled has no dependency on Tailscale-issued certificates. An explicit withdrawal closes the affected listeners, drains tracked streams and checks the embedded configuration. A failed drain or uncertain withdrawal fails closed. Local checks cannot guarantee how quickly a changed remote policy reaches the device.

## Capacity before HTTP

The [embedded adapter](../transport/tsnet/capacity.go) allows up to 48 pending offers, eight per original source IP, before spawning workers. An offer expires after two seconds. Verification moves it into a separate transfer budget until both directions close. A refused offer closes immediately. [Rust](../src/ingress/tailnet.rs) checks the same limits before accepting TLS work and allows five seconds for the handshake.

| Connections | Total | Per stable node | Per tailnet user |
| --- | ---: | ---: | ---: |
| Ordinary transfers | 112 | 24 | 32 |
| Extra transfers reserved for dashboard access | 16 | 4 | 6 |
| Dashboard TLS after checking the exact name | 24 | 6 | 8 |

Changing IP family, source port, destination Service or peer incarnation does not reset the node or user count. The application path has its own ceiling of 96 connections and 32 per account. The HTTP layer applies account and stream limits separately.

When an ordinary limit is full, only a verified, currently monitored dashboard peer on the device listener can use a reserved slot. The adapter sets `Incoming.control_only`. The trusted caller must copy this restriction with `Peer::control_only` before passing the stream to `Listener::accept_device`. Rust refuses an app SNI on that connection, including an otherwise valid custom domain. The flag grants no account authority. First-time pairing still needs ordinary capacity. A distributed flood can exhaust the separate pool for unverified offers.

## Dashboard peer authority

The [in-process operator interface](../transport/tsnet/lib.rs) supplies `Incoming.control` only on the device listener with the dashboard enabled. Require the exact dashboard origin, current operator policy and an authenticated account channel before using it. Its peer and user come from the verified connection. An ordinary HTTP disconnect, another TCP connection or a change of address family leaves the dashboard incarnation intact.

Call `Device::recheck` with the original authority when opening a ceremony, immediately before terminal approval and during protected work. It verifies the device and the current owner using the embedded client's [PeerByID](https://github.com/tailscale/tailscale/blob/v1.106.7/client/local/local.go#L1224) and [WhoIsNodeKey](https://github.com/tailscale/tailscale/blob/v1.106.7/client/local/local.go#L406). Unknown online status denies access. The first check arms monitoring of that binding even after the last app grant expires. The table has 4,096 slots. Release an unused binding with `forget_control` after cancelling its ceremonies and revoking any access.

A single coordinator must drain `Device::loss` and serialize changes to the protected binding and credential. The [adapter](../transport/tsnet/control.go) repeats the oldest event until `acknowledge` confirms that the coordinator applied it. Pending events block fresh authority for the affected peer.

| Event | Required action before acknowledgement |
| --- | --- |
| `TransportLost` from offline status, a failed lookup or rekey | Cancel pending work, sessions and streams for that incarnation. Require fresh sign-in. Continue watching the stable binding while offline. |
| `IdentityLost` from removal, changed node or user, revoked authorization, expiry, tagging or sharing | Also retire the binding and credential durably. Require new pairing even if the original IDs return. |

Overflow of the 256-event queue or a broken subscription closes dashboard authority. Closing the device with outstanding events returns an error. Any gap, unclean stop or uncertain commit requires reconciliation before resuming. The queue is in memory. The coordinator must record interruptions durably and re-arm each verified binding with `restore_control` before serving. Persist only the protected binding under the pinned device, tailnet and enrollment. Every restart requires a fresh agent session and sign-in. The SDK cannot reconstruct unobserved policy changes during an outage. The adapter does not implement the account coordinator or its durable commit.

## Choosing a name

- **Operator domains.** The edge uses the installation's verified wildcard chains. Routes share the device IP. The exact device FQDN remains reserved for the optional dashboard.
- **Services.** The administrator defines TCP 443, authorizes a tagged host, verifies sole assignment and provides the exact Service FQDN and VIPs. A share checks the opaque label, current host, assigned addresses, [service-host capability](https://github.com/tailscale/tailscale/blob/v1.106.7/tailcfg/nodecap/nodecap.go#L287) and any visible Service definition. The adapter never treats successful advertisement as approval. It waits within the original one-second publication deadline for the control plane to return the mapping. No listener opens during this wait. If approval is still missing, it withdraws the advertisement. A later approval requires another explicit attempt. The client cannot prove that an administrator will never add another host.
- **Dashboard.** Only the enabled node FQDN is eligible for dashboard certificate work. The transport checks MagicDNS and certificate eligibility before using [CertPairWithValidity](https://github.com/tailscale/tailscale/blob/v1.106.7/client/local/cert.go#L119). It verifies key, exact SAN and chain. The caller must explain public certificate logs before issuance, keep keys private, schedule renewal and enforce expiry. The private peer must also prove it is using a browser approved by the owner.

### Why the SDK convenience listener was unsuitable

The [documented Service API](https://tailscale.com/docs/reference/tsnet-server-api#serverlistenservice) advertises a node and binds a [host loopback socket](https://github.com/tailscale/tailscale/blob/v1.106.7/tsnet/tsnet.go#L2028). Its [PROXY header](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/ipnlocal/serve.go#L756) can carry the node address in place of the original Service VIP. A host-side listener would also need authentication against unrelated local callers.

The prototype uses the embedded LocalClient to [declare the port](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/serve.go#L971) with an empty handler. The [userspace network stack](https://github.com/tailscale/tailscale/blob/v1.106.7/wgengine/netstack/netstack.go#L1765) can then deliver the original connection directly to an exact VIP listener without a host TCP forwarder. This relies on behavior of the pinned implementation. Revalidate it on every SDK update. Never fall back to an unauthenticated loopback hop.

An independent socket inventory also found that the default [PeerAPI server](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/ipnlocal/peerapi.go#L93) opened a wildcard TCP listener in the disposable Linux network namespace. The [archive build](../transport/tsnet/build.tags) omits this feature and the startup guard rejects a build that includes it. Tailscale's own UDP transport and outbound coordination are separate from application TCP delivery.

## Check offline linkage on Linux and macOS

Run `transport/tsnet/check --archive` with the pinned modules and Rust
dependencies available. The command verifies the source and notices,
runs Go race tests and Rust ingress tests, then links and tests the
optimized ABI executable. It prints archive sizes and linked system
libraries. It starts no control server and enrolls no device.

On 19 December 2026 UTC the Linux x86-64 check produced a 61,229,560-byte
archive and a 26,929,128-byte test executable. Apple arm64 produced
50,999,064 and 21,931,888 bytes respectively. Both passed. These are
test artifacts. The macOS installer still lacks a verified enrollment
helper and process boundary for device credentials. The installed
device remains Linux-only and requires separate network checks.

## Reproduce on Linux

Use a native Go 1.27.5 or compatible newer compiler, a C compiler, Rust, Python 3, iproute2, util-linux and user/network namespaces. Run from the repository root.

```sh
transport/tsnet/check
```

The check verifies modules, formatting, Go vet, Rust Clippy and locked Rust tests. It compiles the Go race tests, runs them inside a fresh loopback-only network namespace and writes the Go license inventory to `target/tsnet/go-notices.txt`. It fails if it cannot isolate the synthetic network. Module downloads are build-time dependencies. No real login, device enrollment, host trust changes or external network access occur in the synthetic test network.

The fixture uses a temporary control server, relay, independent incumbent on loopback 443, two real tsnet stacks and private test certificates. It checks the host TCP tables, stable identity, two simultaneous Services, node and custom-domain traffic, IPv4 and IPv6 destination metadata, SNI and ALPN, unchanged bidirectional bytes, a blocked writer, missing approval, stale withdrawal, peer loss, approval loss and device loss.

The test takes a copy of the private store with two live advertisements. It removes both before reopening the same node, checks its public key and pinned identity, rejects stale handles and verifies a fresh share. It also exercises the SDK certificate cache, including replacing a private test leaf, rejecting a missing eligibility grant, retiring a Service when its certificate eligibility disappears, closing the dashboard after MagicDNS loss and refusing access after withdrawal. This does not exercise ACME issuance or renewal. The baseline uses Go at both TLS endpoints.

### Rust application admission

Run the extended check on Linux with the same prerequisites and `sha256sum`.

```sh
transport/tsnet/check --edge
```

The [synthetic test](../transport/tsnet/fixture_linux_test.go) links a [Rust test library](../transport/tsnet/fixture.rs) into the Go race test. The existing Go process owns the device. Rust calls the same `Device::accept` ABI as the standalone archive and hands the socket pair and verified metadata to [private ingress](../src/ingress/tailnet.rs). The Go client checks the private certificate chain. Rust terminates TLS and runs the same HTTP/1.1 and HTTP/2 handlers as loopback. The default build omits the private listener and the Go dependency.

The private listener has a separate name registry. A Service request must match the current publication ID, virtual address, Service FQDN and SNI. After withdrawal, the same owner can rebind the hostname with the same verified VIPs and a newer activation ID from the device. A custom domain must match an exact reservation one label below the account's assigned zone on the device address. The dashboard name stays reserved. Private clients must negotiate HTTP/1.1 or HTTP/2 through ALPN. A browser grant belongs to one live publication, the stable tailnet, node and user IDs and the peer's current incarnation. A second HTTP request on the same TLS connection must still present an approved cookie for the same origin.

The fixture supplies two in-memory account backends. It loads private test leaves from the SDK cache for Services and a private wildcard per domain. Most checks inject synthetic browser approvals. A [separate HTTP/2 client](../transport/tsnet/pairing_linux_test.go) submits the visitor forms and checks that the owner sees the same comparison code and peer. With the Go device still running, an empty Rust edge refuses a lingering Service advertisement. After explicit republication the old cookie still fails. The separate transport recovery check reopens the device from a saved store.

## Evidence and release blockers

- **Linux measurements.** On 19 December 2026, Linux 7.2.11-arch1-1 x86-64 on a Ryzen 7 5800X with Go 1.27.5, tsnet v1.106.7 and Rust 1.95.0 passed 11 Go tests under the race detector and two Rust tests. The native archive measured 61,108,584 bytes. The stripped Rust test executable built with `cargo test --release --locked --no-run` measured 24,419,200 bytes and passed with an empty executable search path. Its only dynamic dependencies were the Linux loader, libc and libgcc_s. The final CLI size and startup cost remain unmeasured.
- **Service operations.** Prove actual control-plane approval and withdrawal including delayed approval, address changes, withdrawal after a crash, real MagicDNS, HTTPS provisioning and renewal, and both direct and relayed paths. Check unrelated host networking on a host with an existing identity. A local configuration readback cannot establish remote convergence.
- **N9 synthetic evidence.** On 19 December 2026 the extended Linux check passed 22 Go race tests, two Rust adapter tests and six private ingress tests. Two simultaneous Services and two wildcard zones reached their intended Rust backends. Crossed VIPs, aliases, a changed publication, missing or unsupported ALPN, wrong HTTP authority and a copied grant failed. A dual-stack peer kept its grant across address families. A second account stayed usable when the first hit its quota. A second tsnet client required its own approval. The namespace retained its independent TCP 443 listener.
- **Revocation and reactivation.** Seven synthetic cancellation checks each allowed two seconds from the request until both acknowledgement and closure of a held HTTP/2 stream. The slowest took 712 ms rounded up. Another grant remained usable on the same connection after individual revocation. Withdrawing and reactivating a Service twice left the other Service's TLS connection usable. After all browser connections closed, disqualifying and restoring a peer invalidated both an active cookie and an approved request awaiting redemption. A fresh pairing succeeded.
- **N6 and N12 capacity.** In the [isolated saturation test](../transport/tsnet/capacity_linux_test.go), five tsnet clients held 112 verified connections waiting for a TLS ClientHello. The first visitor's 25th connection failed. A separate monitored owner completed TLS to the exact dashboard name while a Service on the same device refused an extra connection from that owner. This proves access to the TLS callback. The full two-account load and browser sign-in checks remain separate.
- **N12 transport evidence.** The [isolated control test](../transport/tsnet/control_linux_test.go) rechecked a verified peer through the Rust ABI after closing the TCP connections. IPv4 and IPv6 shared one dashboard incarnation. An offline interval produced a session loss. Restoring a protected binding with the wrong user failed. After simulating 24 hours of inactivity, a user change and immediate return to the original ID produced an identity loss. Rust rejected the old authority. An unacknowledged loss prevented a clean shutdown. Separate checks covered a changed address, rekey, removal, event order and overflow. These checks exercise the transport interface only. They issue no dashboard session and persist no credential.
- **Browser and policy.** Still required are actual browser pairing and revocation, real OS account boundaries, production certificate and policy reloads, and the separate dashboard pairing flow. The synthetic test supplies its own network, approvals and trust roots. It establishes neither headless cold boot nor Mac browser compatibility.
- **Distribution.** Build and inspect all four native packages. Check advisory status, compiler and linked dependencies, startup behavior, binary size, macOS framework linkage, memory and full notices. The Go inventory is an input to release review. It covers the Go toolchain, imported modules and package-level license files for the tested build.
