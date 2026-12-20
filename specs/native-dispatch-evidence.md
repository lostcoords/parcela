# Private dashboard dispatch

**PARC-92 · Gate E and N12 remain closed.** The Linux `native-tailnet`
feature adds the [edge registry](../src/machine/edge/dispatch.rs) and the
[account verifier](native-browser-approval.md). The registry has no listener,
device lifecycle, account message parser or CLI. Neither the released build
nor the ordinary `native` feature includes remote dashboard approval.

## Storage and authority

One edge process holds a private directory lease and serializes changes to
[dispatch.sqlite3](../src/machine/edge/dispatch/database.rs). Use a dedicated
0700 directory owned by the unprivileged edge with 0600 singly linked regular
files. Run database operations off async request threads. Initialize an empty
directory once. Open an existing store on subsequent boots. A missing,
unreadable or damaged registry requires operator reconciliation.

Build `Policy` from the current machine, verified device identity and explicit
operator grants for enabled enrollment UUIDs. A recycled UID cannot select an
old enrollment. A new revision closes existing channels and suspends the
bindings of removed accounts. Re-enabling an enrollment cannot revive them.
The installation, edge UID, tailnet, device node and actual dashboard FQDN
must match the original pin. Never substitute another registry after a failed
open or policy change.

The edge retains the peer's numeric ID for monitoring, stable node and
user IDs, enrollment, credential ID digest and reservation state. A node
belongs to at most one enrollment. A retired digest stays unavailable even
after replacement or release. Public keys remain with the
account. No browser sessions, public keys, invitation codes, channel IDs or
transport incarnations are written to the edge database.

## Coordinator contract

1. **Restart.** Opening the registry marks monitoring dirty before admission.
   `monitors()` includes every active binding, even if the account is offline.
   Re-arm each [transport watch](embedded-tsnet.md#dashboard-peer-authority).
   After a clean shutdown, `restore_monitors` requires the exact restored set.
   After an abrupt exit or monitoring gap, ordinary restoration is refused.
   Keep admission closed until the trusted operator or coordinator has
   reconciled the interruption, checked identities and suspended any losses.
   Only then call `reconcile_gap` with the exact verified set. The registry
   cannot infer identity changes during an outage.
2. **Account connection.** Pass the authenticated enrollment and server-issued
   session to `attach`. Hold the returned channel only for that connection.
   Compare its `snapshot()` with the account store's `inventory()`. Call
   `reconcile` and use the matching snapshot for account startup. Missing or
   incomplete account writes close the corresponding edge rows. A previously
   closed row needs explicit resolution. A disconnected account keeps its
   reservations. Always require fresh sign-in after restart.
3. **Peer verification.** Check the private listener, exact destination, TLS
   name, authority, policy and live peer before `lookup`. Only `Ok(None)`
   means the peer is unassigned. A blocked or disconnected owner must never
   fall through to another account or a pairing invitation. Bind the peer to
   the single permitted owner invitation or selected server session. Construct
   `Proof` inside the edge from the verified monitor and current peer, using
   the session ID as the account channel epoch. Ignore account-supplied
   transport metadata.
4. **Approval.** Recheck the live peer and deadline at commit. `stage`
   atomically compares the expected binding and reserves the new digest.
   First registration requires an empty slot. Replacement requires the exact
   suspended binding and the same peer. A staged reservation denies access.
   Call `activate` only after the account confirms durable acceptance, with
   the same channel, binding and freshly rechecked transport incarnation.
   An interrupted stage cannot be activated on another channel. Check
   `verify` on sign-in and protect requests and streams with live authority,
   the account session and the current reservation.
5. **Loss and removal.** Stop affected work before acknowledging transport
   events. `transport_lost` cancels an outstanding approval for that
   incarnation. Cancel account ceremonies, sessions and streams too.
   `identity_lost` durably suspends the exact peer even without a live agent.
   For owner revocation call `suspend` during account deletion. Only after
   that deletion succeeds may `unbind` release the node. A disconnected
   or uncertain removal stays reserved. A disabled enrollment remains in
   machine policy. On re-enrollment the installer retires its private store
   and replaces the enrollment ID. The next dispatch startup can then
   release the old suspended node binding, retaining the credential digest.
   Never expose these coordinator calls directly to accounts.
6. **Shutdown.** Call `interrupt` on monitoring gaps. Mark clean with
   `shutdown` only after stopping admission, handling pending losses and
   closing the device successfully. A failed database commit stops dispatch.

## Linux checks on 19 December 2026

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets --features native-tailnet -- -D warnings
cargo test --locked --lib --features native-tailnet machine::edge::dispatch::
```

Formatting, Clippy and all thirteen [registry tests](../src/machine/edge/dispatch/tests.rs)
passed in disposable Linux directories. Two synthetic account channels raced
for a single peer and for a single credential on different peers. Each race
produced exactly one reservation. A child process exited without cleanup
between reservation and account acknowledgement. The next edge required gap
reconciliation, preserved the active owner and refused the unconfirmed device.
An injected SQLite abort stopped dispatch and preserved the staged reservation.
Other checks covered monitor identity, stale and disabled owners, credential
replacement, mismatched inventories, quotas, re-enrollment, metadata, links,
corrupt data and exclusive access.

The device, transport observations and authenticated account claims in these
tests are synthetic. The tests make no network or system changes. They do
not exercise real agent IPC, a live tailnet, several OS accounts, physical
power loss, a cold boot or macOS. The [account browser checks](native-browser-approval.md)
and [embedded transport checks](embedded-tsnet.md) run separately.
