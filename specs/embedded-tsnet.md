# Embedded tailnet transport

[PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101) · [Gate E](native-ingress.md#delivery-and-release-gates) · [Acceptance contract](native-ingress-contract.md#embedded-tailnet-transport)

**Decision.** Keep a single userspace Tailscale device behind the [Rust edge interface](../transport/tsnet/lib.rs). The isolated crate links a pinned Go archive. The installed process needs no Go toolchain, host daemon socket, second SDK or external forwarder. Local development must never start this device.

**Status.** This is a feasibility build outside the released CLI and its dependency graph. Real enrollment, sharing, remote management and reviews remain disabled in the replacement. Passing the isolated fixture does not pass N9 or N12.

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

The adapter polls active peer and device evidence once per second. Loss of a Service approval or its HTTPS eligibility cancels that publication. Loss of the device cancels all its streams. With the dashboard enabled, losing MagicDNS or dashboard HTTPS eligibility stops the entire optional device. The transport cannot distinguish the dashboard from custom-domain traffic on the same encrypted device listener. A domains-only installation with the dashboard disabled has no dependency on Tailscale-issued certificates. An explicit withdrawal closes the affected listeners, drains tracked streams and checks the embedded configuration. A failed drain or uncertain withdrawal fails closed. Local checks cannot guarantee how quickly a changed remote policy reaches the device.

## Choosing a name

- **Operator domains.** The edge uses the installation's verified wildcard chains. Routes share the device IP. The exact device FQDN remains reserved for the optional dashboard.
- **Services.** The administrator defines TCP 443, authorizes a tagged host, verifies sole assignment and provides the exact Service FQDN and VIPs. A share checks the opaque label, current host, assigned addresses, [service-host capability](https://github.com/tailscale/tailscale/blob/v1.106.7/tailcfg/nodecap/nodecap.go#L287) and any visible Service definition. The adapter never treats successful advertisement as approval. It rolls an unapproved request back. A later approval requires another explicit attempt. The client cannot prove that an administrator will never add another host.
- **Dashboard.** Only the enabled node FQDN is eligible for dashboard certificate work. The transport checks MagicDNS and certificate eligibility before using [CertPairWithValidity](https://github.com/tailscale/tailscale/blob/v1.106.7/client/local/cert.go#L119). It verifies key, exact SAN and chain. The caller must explain public certificate logs before issuance, keep keys private, schedule renewal and enforce expiry. A private peer still requires the separate owner pairing and passkey flow.

### Why the SDK convenience listener was unsuitable

The [documented Service API](https://tailscale.com/docs/reference/tsnet-server-api#serverlistenservice) advertises a node and binds a [host loopback socket](https://github.com/tailscale/tailscale/blob/v1.106.7/tsnet/tsnet.go#L2028). Its [PROXY header](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/ipnlocal/serve.go#L756) can carry the node address in place of the original Service VIP. A host-side listener would also need authentication against unrelated local callers.

The prototype uses the embedded LocalClient to [declare the port](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/serve.go#L971) with an empty handler. The [userspace network stack](https://github.com/tailscale/tailscale/blob/v1.106.7/wgengine/netstack/netstack.go#L1765) can then deliver the original connection directly to an exact VIP listener without a host TCP forwarder. This relies on behavior of the pinned implementation. Revalidate it on every SDK update. Never fall back to an unauthenticated loopback hop.

An independent socket inventory also found that the default [PeerAPI server](https://github.com/tailscale/tailscale/blob/v1.106.7/ipn/ipnlocal/peerapi.go#L93) opened a wildcard TCP listener in the disposable Linux network namespace. The [archive build](../transport/tsnet/build.tags) omits this feature and the startup guard rejects a build that includes it. Tailscale's own UDP transport and outbound coordination are separate from application TCP delivery.

## Reproduce on Linux

Use a native Go 1.27.5 or compatible newer compiler, a C compiler, Rust, Python 3, iproute2, util-linux and user/network namespaces. Run from the repository root.

```sh
transport/tsnet/check
```

The check verifies modules, formatting, Go vet, Rust Clippy and locked Rust tests. It compiles the Go race tests, runs them inside a fresh loopback-only network namespace and writes the Go license inventory to `target/tsnet/go-notices.txt`. It fails if it cannot isolate the synthetic network. Module downloads are build-time dependencies. No real login, device enrollment, host trust changes or external network access occur in the synthetic test network.

The fixture uses a temporary control server, relay, independent incumbent on loopback 443, two real tsnet stacks and private test certificates. It checks the host TCP tables, stable identity, two simultaneous Services, node and custom-domain traffic, IPv4 and IPv6 destination metadata, SNI and ALPN, unchanged bidirectional bytes, a blocked writer, missing approval, stale withdrawal, peer loss, approval loss and device loss.

The test takes a copy of the private store with two live advertisements. It removes both before reopening the same node, checks its public key and pinned identity, rejects stale handles and verifies a fresh share. It also exercises the SDK certificate cache, including replacing a private test leaf, rejecting a missing eligibility grant, retiring a Service when its certificate eligibility disappears, closing the dashboard after MagicDNS loss and refusing access after withdrawal. This does not exercise ACME issuance or renewal. The TLS client and terminator in that fixture are Go test clients. Rust tests exercise the linked ABI and shared metadata fixture separately.

## Evidence and release blockers

- **Linux measurements.** On 19 December 2026, Linux 7.2.11-arch1-1 x86-64 on a Ryzen 7 5800X with Go 1.27.5, tsnet v1.106.7 and Rust 1.95.0 passed 11 Go tests under the race detector and two Rust tests. The native archive measured 61,108,584 bytes. The stripped Rust test executable built with `cargo test --release --locked --no-run` measured 24,419,200 bytes and passed with an empty executable search path. Its only dynamic dependencies were the Linux loader, libc and libgcc_s. The final CLI size and startup cost remain unmeasured.
- **Service operations.** Prove actual control-plane approval and withdrawal including delayed approval, address changes, withdrawal after a crash, real MagicDNS, HTTPS provisioning and renewal, and both direct and relayed paths. Check unrelated host networking on a host with an existing identity. A local configuration readback cannot establish remote convergence.
- **Browser and policy.** Integrate the validated stream with Rust TLS and application admission. Exercise real clients, a revoked browser on a retained connection, a second account, quota isolation and the separate dashboard pairing flow. A synthetic client cannot prove headless cold boot or Mac browser compatibility.
- **Distribution.** Build and inspect all four native packages. Check advisory status, compiler and linked dependencies, startup behavior, binary size, macOS framework linkage, memory and full notices. The Go inventory is an input to release review. It covers the Go toolchain, imported modules and package-level license files for the tested build.
