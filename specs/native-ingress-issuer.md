# Issuer ownership and Gate C evidence

The native edge uses an exact TLS name for each reserved app and dashboard. See the [release gates](native-ingress.md#delivery-and-release-gates) and [N8 acceptance criteria](native-ingress-contract.md#verification-and-operating-budgets). This implementation is isolated from v0.14.

## Who holds each key

| Role | Material and authority |
| --- | --- |
| Administrator | An offline maintenance directory, mode 0700, holds the installation root bundle. `provision` creates a fresh root and a separate intermediate. A repeated invocation verifies the existing installation. Export only the public anchor to an administrator-owned location. |
| Issuer | An administrator-owned directory with traverse permission for the issuer holds `issuer.pem`, mode 0440, owned by root with a dedicated signer-only group. The signer can read the bundle and cannot replace it, write to it or change its mode. The bundle contains the intermediate key, certificate and public root. The issuer reads the reservation and enrollment independently before signing. It cannot open the root key. |
| Edge | The edge verifies the issuer's Unix peer identity and the response against its own copy of the root. The TLS key stays in memory in the edge. The request carries one hostname, its immutable binding UUID and a public key. The signer has no CSR or extension configuration API. |
| Account | The CLI can inspect the exported PEM and compare its SHA-256 fingerprint. Trust and removal require an explicit operator decision. A lost issuer key requires retiring the corresponding anchor and rebuilding trust. |

The root lasts 3,650 days, the intermediate 180 days and a leaf at most 24 hours. A child stays inside its parent's validity. Both CAs carry critical DNS subtree restrictions for `localhost` and `local` and exclude the full IPv4 and IPv6 ranges. The signer accepts only one canonical label under either suffix when its independent lookup approves that exact name. One signer serves at most 16 concurrent jobs and admits 32 authenticated requests per one-second window. Each client combines concurrent requests only when both hostname and binding UUID match.

The installer must keep all ancestors protected, pre-create the role directories and reserve a unique, nonzero primary group for the signer. Pass that group ID to provisioning and rotation. The signer must be able to traverse the directory tree through its primary group. Do not enroll other accounts in that group. Bind the Unix socket as the issuer in its own protected runtime directory with access for the edge. The peers check each other's UID before exchanging certificate requests. A root-created listener would present the wrong identity. Use a separate certificate resolver for each listener. Reserve a slot for the exact name and binding UUID before verification. Remove that slot when revoking its binding and separately drain associated routes. Reloads serialize within a slot. A delayed withdrawal must match the exact slot, even when an account reconnects to the same reservation.

Refresh when `Slot::renewal_due` first reports true, 60 percent through the common validity interval. A temporary read failure in the reservation registry or an unavailable issuer leaves an authorized, valid chain serving with `renewal_pending`. Retry with backoff. A confirmed denial from a successful lookup retires the slot immediately. Administrator rotation replaces the intermediate bundle atomically with the same root. Restart the signer and renew the edge slots. Rotation cannot invalidate credentials another client has already received. A key compromise requires independent retirement of the old trust anchor.

Operator certificates use a separate trust store. Load a complete PEM chain in leaf-first order without the root and one protected, unencrypted private key. An `Exact` assignment accepts only that DNS name and rejects wildcard material. A `Children` assignment accepts immediate child labels and permits a matching one-label wildcard. It excludes the parent itself. An unchanged authorized binding can continue serving its previous valid chain if a reload fails. Replacing the binding or removing its trusted issuer closes that path. A new chain replaces the whole entry even if its leaf is identical.

## Linux checks on 19 December 2026

On the [reference host](native-ingress-evidence.md), run the following from the repository root. Select a free high loopback port. The browser fixture requires Linux NSS `certutil` and a headless Playwright Chromium build, or `PARCELA_CHROMIUM_EXECUTABLE` set to a compatible browser.

```sh
cargo test --locked --lib ingress::issuer::
cargo build --locked --example native-issuer
(cd tests/fixtures/hmr && npm ci --ignore-scripts)
node tests/fixtures/hmr/check-issuer.mjs target/debug/examples/native-issuer 32641
```

All 15 focused Rust tests passed. They exercised a temporary SQLite outage followed by recovery and revocation, concurrent reservation changes, and independent control and delegated DNS policy. They covered the issuer restrictions, both Unix identity checks, coalescing, malformed frames, error handling, file permissions, interrupted provisioning, simulated clock changes, retirement, and a TLS connection that served a changed intermediate while preserving the leaf.

Chromium 155.0.8059.84 and Brave 156.1.98.60 (Chromium 156.0.8078.48) each rejected the untrusted root, accepted it in an isolated NSS profile, accepted the renewed chain and rejected the root after removal. The other profile anchor remained installed. The TLS client also observed rejection of unknown and retired names, continued service during a forced signer exit and a fresh leaf and intermediate on recovery. The three executable roles ran under one disposable test context and one OS UID. No host trust store changed.

The separate `cargo test --locked --test issuer_accounts -- --ignored` check passed on Linux with subordinate UID and GID mappings. It creates private user, PID, mount and network namespaces and a disposable filesystem root. A namespace administrator provisioned the CA. The signer read the intermediate bundle but failed to change its permissions, write to it or remove it. The edge received its certificate over the issuer socket. A concurrent third unprivileged UID could reach the socket but received no certificate. Neither edge nor third UID could read either key bundle. Filling the issuer filesystem to capacity refused rotation and left the original bundle intact. Removing the filler allowed rotation under the original root.

These results leave OS trust installation and removal, real sleep and boot, macOS, deployed domain rotation and integration with machine enrollment unverified. The fixture never installs a system service or connects to a remote network.
