# Headless dashboard passkey proof

**PARC-92 · Gate E and N12 remain closed.** The [account-side verifier](../auth/passkey)
is a separate Rust crate. The Linux `native-tailnet` feature links it for
[edge dispatch checks](native-dispatch-evidence.md). The released CLI and
ordinary native build offer no remote pairing or dashboard listener. The
[remote dashboard contract](native-ingress-contract.md#remote-dashboard)
defines the remaining work. The [live Mac check](native-private-access.md#live-dashboard-result)
used a virtual authenticator. The results below describe the isolated verifier.

## Boundaries

The user service receives the installation, enrollment, tailnet and actual device
FQDN from trusted policy. This FQDN is the complete WebAuthn relying party ID.
The only allowed origin is HTTPS on that device's port 443. Subdomains,
alternate ports, related origins and embedded ceremonies are refused.
The [webauthn-rs passkey API](https://docs.rs/webauthn-rs/0.6.3/webauthn_rs/struct.Webauthn.html)
handles registration and authentication. Both ceremonies require
[user verification](https://www.w3.org/TR/webauthn-3/#user-verification).
The user service keeps one-use ceremony state in memory.

The private edge must verify the exact listener, destination, TLS name,
authority and allowed user-owned peer before dispatch. It supplies the
tailnet, stable node ID, user ID and live peer incarnation through an
authenticated channel. Each new channel also carries a fresh session UUID
as its epoch. These fields are absent from the browser protocol.

[Tailscale device approval](https://tailscale.com/docs/features/access-control/device-management/device-approval)
applies when enabled. Tailnet policy controls which devices can reach the installation.
The SDK checks `MachineAuthorized` for its own node. A remote peer record
can omit that field. For an incoming connection, use the SDK’s
[WhoIs lookup](https://tailscale.com/docs/reference/tsnet-server-api)
for its exact source. Require a known node ID, a node key, a matching
user profile and an unexpired, user-owned device. Reject shared devices,
tagged nodes, WireGuard-only nodes and peers limited to the peer API.
Dashboard approval also requires the current online peer and the separate
owner and passkey checks below.

A synced passkey on another device cannot satisfy that connection check.

The channel task holds the handle from `Agent::attach`. Drop it immediately
on loss to deny access even if a storage operation holds the user service lock.
Call `disconnect_edge(epoch)` to discard all sessions, outstanding challenges
and open invitations for that channel. Replacing the channel does the same
even if the new transport reuses a peer incarnation number. Neither the
epoch nor the incarnation is stored in the device credential.

1. An authenticated interactive owner terminal holds one five-minute
   invitation. Closing that terminal drops its handle. The edge must keep a
   single unambiguous destination for this window without publishing an
   account chooser.
2. A request creates a fresh challenge and a short-lived, host-only
   `__Host-parcela-ceremony` cookie. The server keeps the digest. Reject
   duplicate cookies at the HTTP boundary. The cookie and verifier state
   expire in two minutes. The original terminal deadline still applies.
3. Successful registration creates a comparison code for the terminal and
   browser. Confirm once in the same terminal after checking the device,
   user, origin and account. A code alone has no authority. A successful
   confirmation stores a credential. Sign-in still needs a fresh assertion.
4. A sign-in selects exactly one stored credential by the protected peer
   binding. Check the resulting server-side session against the same live
   peer on every request and throughout active work. Drop it on logout.
   The session ends after twelve hours at most. Restart, transport loss and
   revocation invalidate it. A delayed event for an old incarnation cannot
   revoke a new one.

## Account storage and edge contract

Use a fresh disposable installation of this candidate. The version 2
account file replaces the earlier prototype format. Older files block
opening. Never delete an existing store to make a connection succeed.

The [account store](../auth/passkey/src/storage.rs) has one writer per
enrollment. The caller supplies an absolute path to an existing, private
account state directory outside projects. `Store::initialize` exclusively
creates `passkeys/`. On later boots use `Store::open`. It refuses missing
data, an existing writer, unfinished writes, corrupt or duplicate records
and changes of UID, installation, enrollment, tailnet or device FQDN. Never
retry a failed open as initialization.

Each [file operation](../auth/passkey/src/storage/files.rs) uses a directory
descriptor. Open each path component without following links, check directory
ownership and mode 0700 at the private boundary, then require singly linked
regular files owned by the account with mode 0600. The snapshot contains
a 32-byte SHA-256 checksum followed by bounded, versioned JSON. The checksum
detects accidental damage. As in the [ownership model](native-ingress-contract.md),
software running as the same OS user is inside that user's trust boundary.

Only the account holds public keys, counters, backup flags and random WebAuthn
user handles. The protected edge receives a `Binding` with the exact scope,
stable node and user IDs and SHA-256 digest of the credential ID. Keep even
that binding off the browser and the network adapter. Sessions, cookies,
comparison codes, channel epochs and challenges stay in memory.

1. `Store::connect` takes the complete protected inventory for this enrollment.
   Active records must match byte for byte. A staged record stays closed even
   with a matching edge entry. The resulting `Account` owns the writer lease.
   Serialize its operations. Attach the verifier channel only after edge
   reconciliation and durable local suspension of closed bindings. A failed
   handshake leaves private admission closed.
2. `Account::confirm` stages the record before requesting a protected edge
   reservation. The callback receives the expected old binding, new binding
   and a commit guard. Atomically require an unoccupied peer for `None` or
   an exact prior binding for replacement. Enforce unique peers and credential
   IDs across enrollments. Check the guard at commit and return the exact
   acknowledged binding. Keep dispatch closed until account success.
3. `Account::finish_login` stages the updated public record and requires
   the same check against the current machine binding. A failed or uncertain
   counter update blocks existing sessions and future logins for that device.
   Each guard lookup must independently query live transport evidence.
4. `Account::suspend` invalidates the device's sessions and records the
   suspension. `Account::delete` requires a durable suspension. The edge
   must acknowledge removal of the exact binding before the account erases
   the credential. An interrupted replacement stays closed if both bindings
   cannot be confirmed. The installed candidate requires removal followed
   by fresh pairing. Only the test driver exercises in-place replacement.

Writes [sync the data and directory](https://man7.org/linux/man-pages/man2/fsync.2.html).
For activation, [atomic exchange](https://man7.org/linux/man-pages/man2/rename.2.html)
keeps the closed snapshot under `pending-write` while the new data and its
directory entry reach disk. A final live peer and deadline check decides
whether to remove the marker or restore the closed snapshot. The directory
is synced again before returning. A final sync error disables the writer and
recreates the marker if the filesystem still accepts writes. Keep the edge
reservation closed on any such error. An unsupported exchange fails closed.
A leftover marker blocks the entire store. Preserve both files for
reconciliation. There is no automatic repair or machine-side recovery tool.

## Owner decisions

Use `parcela ui --devices` on the host as the enrolled owner. The protected
CLI socket lists saved approvals and the most recent 64 decisions for this
account. Each decision contains UTC time, stable peer ID, numeric user ID
and action. The account commits it in the same private snapshot as the
state change. A live loss notification records `identity_lost`. A suspension
discovered at reconnect records `edge_suspended` because identity loss and
policy withdrawal can look the same then. The list is owner-readable history
within the account trust boundary. It provides no tamper protection against
code running as that OS account.

Run `parcela ui --revoke NODE` to revoke one saved peer. If the control
channel is down, the user service opens only the existing matching store under
its exclusive lock. The owner still needs an enabled headless enrollment
and a dashboard assignment. No offline action creates a store, invites
a peer, attaches a verifier or changes network access.

The first durable suspension records `owner_suspended`. A pending result
means the credential remains closed and still needs removal. Recheck
`parcela ui --devices`, then repeat the exact command when the control
channel reconnects. A confirmed removal records `removed`. In JSON,
`connected` reports the user service’s control channel and `active` describes
the saved approval. Neither proves that the browser endpoint is reachable.
Check `parcela doctor` for private device and certificate readiness.

## Reproduce

Use an unprivileged Linux test account with Cargo, a compatible Rust toolchain,
Node, Chromium or Brave, NSS certutil, OpenSSL, iproute2 and user/network
namespaces. The Playwright dependency is pinned in the browser fixture.

```sh
(cd tests/fixtures/hmr && npm ci --ignore-scripts)
auth/passkey/check
PARCELA_CHROMIUM_EXECUTABLE=/usr/bin/chromium auth/passkey/check --browser
PARCELA_CHROMIUM_EXECUTABLE=/opt/brave-bin/brave auth/passkey/check --browser
```

The [browser fixture](../tests/fixtures/hmr/check-passkey.mjs) binds only
inside a new loopback-only network namespace. A synthetic device hostname
resolves to the fixture in a private browser profile. TLS uses an ephemeral
CA in that profile's NSS stores. The browser creates and uses a passkey
through a [virtual authenticator](https://chromedevtools.github.io/devtools-protocol/tot/WebAuthn/).
The Rust account process uses real files under a disposable directory.
The driver kills it with SIGKILL and starts another process against the same
directory. The owner terminal, live peer lookup and protected machine
bindings are test drivers. The edge inventory remains in the test harness.

This proof does not exercise host trust, real SSH, physical authenticators,
Apple synchronization, macOS, MagicDNS, machine enrollment, a live tailnet,
a durable machine dispatch table, cross-user provisioning, power loss,
failing storage hardware or headless startup across a cold boot.

## Results on 19 December 2026

Twenty-two Rust tests passed on Linux x86-64 with Rust 1.95.0. They cover
terminal ownership, bounded issuance, expiry, private peers, channel loss,
late or uncertain commits, single-writer exclusion, exact scope and schema,
link and mode checks, directory substitution, corrupt and oversized data,
pending writes, stale bindings, bounded history, rollback and an injected
final directory sync error. Formatting, all-target Clippy, Rustdoc, Node syntax and
ShellCheck passed. The released CLI dependency tree contains neither this
crate nor WebAuthn.

Chromium 155.0.8059.84 and Brave 156.1.98.60 each passed the same twelve
browser groups with Playwright 1.66.0. The test inspected the authenticator
data to verify that the negative registration and assertion had their user
verification flag clear. The browser still received the required verification
policy in both cases.

| Exercise | Observation |
| --- | --- |
| Invitation | An unsolicited registration, terminal disconnect, unverified registration, wrong code and repeated completion were denied. |
| Approval | Changes to the user, peer incarnation or channel epoch prevented approval. An omitted guard, wrong acknowledgement, conflict or loss of the peer during commit or final activation left no usable credential after restart. |
| Interrupted reservation | Killing the process between edge acknowledgement and account activation left a closed record, even with an exact edge match. |
| Reopening | Missing, duplicated and mismatched edge bindings failed. A duplicated public credential under a different peer was refused even with a valid file checksum. The private file held no session, cookie, challenge or comparison code. |
| Sign-in | A signed assertion from the same host on port 31443, an unverified assertion and a replay were denied. Replacing the TLS leaf preserved access. Process restart required a fresh sign-in. |
| Replacement | A failed counter update closed the session and stayed closed after restart. Explicit replacement with the prior digest succeeded. A delayed removal using that digest failed. |
| Peer disconnect | A cookie on the wrong peer, user or network gave no access. Immediately after disconnect the original peer lost its session and its pending signed assertion failed. A delayed disconnect left its successor signed in. |
| Channel loss | A different epoch could neither use the session nor consume a pending assertion. Replacing the channel with the same peer incarnation or disconnecting the channel explicitly invalidated sessions and signed assertions. A fresh login succeeded. |
| Revocation | A failed detach blocked access after restart. Retrying removal erased the record. A later revocation using the retired digest left the replacement signed in. |
| Offline suspension | A second writer and stale bindings were refused. One saved peer stayed closed while the other signed in. SIGKILL after simulated edge detach preserved the pending decision until explicit retry. Identity loss and completed removal survived restart without any credential material in the history. |
| Reconciliation | A closed binding reported by the simulated edge stayed suspended through another user service restart. Only explicit removal released the credential. |
| Interrupted activation | Killing the account after exchange and directory sync left both files intact. A matching edge acknowledgement allowed neither reopening nor reinitialization. |
