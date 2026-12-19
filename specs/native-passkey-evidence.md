# Headless dashboard passkey proof

**PARC-92 · Gate E and N12 remain closed.** The [account-side verifier](../auth/passkey)
is a separate Rust crate. The released CLI and native installation do not link
it, offer remote pairing or listen for a remote dashboard. The
[remote dashboard contract](native-ingress-contract.md#remote-dashboard)
defines the remaining work.

## Boundaries

The agent receives the installation, enrollment, tailnet and actual device
FQDN from trusted policy. This FQDN is the complete WebAuthn relying party ID.
The only allowed origin is HTTPS on that device's port 443. Subdomains,
alternate ports, related origins and embedded ceremonies are refused.
The [webauthn-rs passkey API](https://docs.rs/webauthn-rs/0.6.3/webauthn_rs/struct.Webauthn.html)
handles registration and authentication. Both ceremonies require
[user verification](https://www.w3.org/TR/webauthn-3/#user-verification).
The account agent keeps one-use ceremony state in memory.

The private edge must verify the exact listener, destination, TLS name,
authority and allowed user-owned peer before dispatch. It supplies the
tailnet, stable node ID, user ID and live peer incarnation through an
authenticated channel. Each new channel also carries a fresh session UUID
as its epoch. These fields are absent from the browser protocol.
Reject tagged, shared, unknown and disallowed peers at the edge. A passkey may
sync, so possession on another device is insufficient.

The channel task holds the handle from `Agent::attach`. Drop it immediately
on loss to deny access even if a storage operation holds the agent lock.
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

The owner must serialize the agent's state transitions. On confirmation the
storage callback must verify uniqueness of both the stable peer and credential
ID across enrollments. Reserve a protected dispatch binding and persist the
matching account-private record before publication. On sign-in the callback
must check that the binding is still active and persist any WebAuthn counter
and backup updates.

For both writes the agent checks fresh transport evidence and the deadline
before staging and after the callback returns. The callback must also use
`CommitGuard::check` inside the storage transaction at its commit point.
Each check needs an independent live peer lookup. Keep staged data private
until the agent confirms success. A timeout, loss of authority, omitted
guard or uncertain outcome must leave the binding closed. Reconcile both
stores before restoring any record. Its dispatch binding, scope and
credential digest must still match. Keep credentials, browser sessions and
all challenge state out of edge storage.
On removal, close admission and streams before reporting success. Keep
incomplete removals closed until reconciled.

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
The owner terminal, transport evidence and storage callbacks are test drivers.
This proof does not exercise host trust, real SSH, physical authenticators,
Apple synchronization, macOS, MagicDNS, enrollment, a live tailnet,
durable machine storage or headless startup across a cold boot.

## Results on 19 December 2026

Ten Rust tests passed on Linux x86-64 with Rust 1.95.0. They cover
terminal ownership, bounded issuance, expiry, stale agents, private peers,
channel replacement and a storage callback that finishes after the deadline
or loses the channel after its commit check. Formatting, all-target Clippy
and ShellCheck passed. The root Cargo dependency tree contains neither this
crate nor WebAuthn.

Chromium 155.0.8059.84 and Brave 156.1.98.60 each passed the same six
browser groups with Playwright 1.66.0. The test inspected the authenticator
data to verify that the negative registration and assertion had their user
verification flag clear. The browser still received the required verification
policy in both cases.

| Exercise | Observation |
| --- | --- |
| Invitation | An unsolicited registration, terminal disconnect, unverified registration, wrong code and repeated completion were denied. |
| Approval | Changes to the user, peer incarnation or channel epoch prevented approval. A storage conflict, missing commit check or loss of the peer before or after staging left no record after agent reconstruction. A different installation, account or device name could not restore a record. Approval alone gave no session. |
| Sign-in | An assertion from the same hostname on port 31443, an unverified assertion and a replay were denied. Replacing the TLS leaf under the same root preserved access. Reconstructing the agent from the record required a fresh sign-in. An uncertain record update closed existing sessions until reconciliation. |
| Peer disconnect | A cookie on the wrong peer, user or network gave no access. Immediately after disconnect the original peer lost its session and its pending signed assertion failed. A delayed disconnect left its successor signed in. |
| Channel loss | A different epoch could neither use the session nor consume a pending assertion. Replacing the channel with the same peer incarnation or disconnecting the channel explicitly invalidated sessions and signed assertions. The stored credential still worked for a fresh login. |
| Revocation | Removing a credential denied access before and after reconstructing the agent. Revoking again with that retired credential’s digest left the replacement signed in. |
