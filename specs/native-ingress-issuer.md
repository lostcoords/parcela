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

The edge checks the full chain supplied by an operator or the embedded Tailscale device. A cross-signed CA can form a valid path to an older root even if the edge also trusts that CA directly. In that case the edge verifies and serves the entire supplied path. It rejects extra certificates, a copy of the final trust anchor, missing issuers and incorrect order. The cache tracks the root that authenticated the full path.

## Explicit trust in the machine candidate

Run `parcela trust --print` to see the administrator-installed public CA path. Use `parcela trust --export` to write its PEM to stdout. Both work without a terminal. Verify the SHA-256 fingerprint shown by the installer or doctor before approving trust.

Run `parcela trust` as the developer in a terminal. It shows the target system store and the current CA fingerprint. A change affects every user of that store. [sudo](https://man.archlinux.org/man/sudo.8.en) ignores cached credentials and prompts for a password when system policy requires one. The explicit command selects the operation. Parcela passes the full fingerprint to the administrator helper for verification. With a passwordless sudo rule the change can take effect immediately. Parcela refuses changes without a terminal or when `PARCELA_NO_TRUST` is set. If trust already matches, it reports the current state without prompting. Declining leaves the exported CA available to clients that accept a custom trust file.

For removal, run `parcela trust --remove <fingerprint>` with the complete 64-character lowercase digest, without colons. The administrator keeps each public export in `anchors/<fingerprint>.crt` under `/etc/parcela` on Linux or `/Library/Application Support/Parcela` on macOS. After uninstall, stage a verified release as administrator at `/opt/parcela/staging/parcela` with root-owned, protected ancestors and use its `trust --remove` command as the developer. The helper accepts a staged release only for removal when the installed executable is gone. It compares the selected digest with the archived or current CA and checks the contents of the matching managed trust file. It preserves the public archive and unrelated sources. If another administrator-managed copy still grants trust, removal reports that the bundle still needs attention.

On Linux the helper detects one supported system store and verifies the extracted TLS CA bundle after a refresh. It uses the installed [Arch Linux](https://man.archlinux.org/man/update-ca-trust.8.en), [Red Hat](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/securing_networks/using-shared-system-certificates_securing-networks) or [Debian](https://manpages.debian.org/bookworm/ca-certificates/update-ca-certificates.8.en.html) trust utility at a fixed path. An interrupted update can be retried with the same command. Unknown or ambiguous layouts refuse changes. The system check makes no claim about a separate browser profile or application-specific trust store.

## Mac trust status

The candidate uses the System keychain and an administrator TLS trust rule. It records a protected, fingerprint-specific public receipt only after the import succeeds and both the administrator TLS policy and the exact System keychain entry match. If interruption leaves material without this receipt, an administrator must inspect it. Parcela refuses to claim or remove that material automatically. A conflicting rule or an existing unmanaged certificate blocks changes. The helper checks the administrator domain through Security.framework and selects certificates by exact digest in the fixed System keychain.

On 21 December 2026, `scripts/check-native-trust-macos` passed the synthetic rule checks and four Rust tests on macOS 26.7.3 arm64, including a read-only lookup of a newly generated, absent CA. Both the login’s temporary directory and a private directory under `/private/tmp` passed. The isolated issuer uses the process group ID because new folders can inherit the parent’s group. The tests made no Keychain changes. A disposable macOS guest is still required to verify the full lifecycle for Gate C.

During an approved installation on a Mac running the same OS, Chrome and Brave rejected the app before approval. After approval, both returned HTTP 200 over TLS 1.3 with their default trust settings. System curl returned HTTP 200 over both loopback address families. The first import installed the certificate and rule but did not save a receipt because the reader rejected the additional `sslServer` metadata. The corrected reader recognized the saved rule without changing it. Existing trust without a receipt remains unmanaged. This installation does not establish clean receipt creation, cancellation or selective removal in a guest.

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

## Linux trust on 20 December 2026

Run `PARCELA_NO_TRUST=1 cargo test --locked --features native --lib machine::trust:: -- --include-ignored --nocapture` on Arch Linux with subordinate UID and GID ranges, `unshare`, `chroot`, `update-ca-trust`, p11-kit and OpenSSL. The ignored check creates a disposable root with two fresh CAs in private user, PID, mount and network namespaces for each driver. Arch uses the installed utility inside that root. Two stubs check the other drivers' command paths, arguments and bundle locations. The Red Hat stub invokes p11-kit for TLS extraction. The Debian stub concatenates the local CRT files.

All three fixtures passed. They called the store code directly after checking the public and internal commands refuse changes with `PARCELA_NO_TRUST`. They exercised the absence of a terminal separately. OpenSSL verified the approved root after installation and rejected it after retirement by archived fingerprint. A second CA stayed trusted and its source remained byte-for-byte identical. Repeated operations were idempotent. Unsafe ownership, symlinks and fingerprint mismatches blocked changes. A separately managed copy of the same root survived removal and Parcela reported that trust remained.

When extraction wrote a new bundle and then failed, Parcela withdrew the new source and refreshed again. It detected a simulated successful rollback that left the root trusted. A failed removal left the source absent and retrying cleared the stale bundle.

The same test at `011691d6` also passed with Debian's actual
`/usr/sbin/update-ca-certificates` inside a Debian 13.8 arm64 guest
running under QEMU system emulation. Run the command above as an
unprivileged Debian user with subordinate ID ranges, `uidmap`, `util-linux`,
`ca-certificates` and OpenSSL. The test copies the utility and its shell
tools into the disposable root. It starts with an empty configuration
and copies no administrator anchors or update hooks. The nested root
passed the same selection, failure, rollback and retirement checks.
The outer guest's CA bundle digest was unchanged. The Arch run with its
two additional driver stubs passed separately.

### Interactive approval in an Arch guest

Run the following as a regular user with KVM and QEMU available. Each
input needs its matching detached Arch signature beside it. The bootstrap
must include OpenSSL and the distribution CA tools.

```sh
scripts/check-native-trust-vm ARCH_BOOTSTRAP PYTHON_PACKAGE SUDO_PACKAGE
```

The driver builds the native CLI by default. To check a packaged core
build, pass `--archive PATH` before the three inputs. The guest runs in
RAM without network adapters or host mounts. It creates a new machine CA, configures HTTPS on
port 32443 and checks that `PARCELA_NO_TRUST=1` blocks terminal changes.
Only the test user's explicit trust commands run without that guard inside
the disposable VM. Discarding the VM discards the account and CA.

On 20 December 2026 the Arch VM passed with sudo 1.9.17p2 using
both a local native debug build and a copy of
the Tower pilot executable at `0fcb92ccee27` (SHA-256
`b5941f8447c1485a2b7f5c012e5e0ba2bef8d46f69e88f8672b84296b7f33008`).
Both `PASSWD` and `NOPASSWD` required fingerprint confirmation. An incorrect
password or a one-digit mismatch left the prior state intact. OpenSSL
accepted the CA after installation and rejected it after removal. Repeating
either operation required no prompt. This tested a fresh guest CA and the
guest's system bundle only.

On 21 December 2026 the networkless Arch guest passed again with the updated
native CLI. With `PASSWD`, a wrong password left the store unchanged and a
correct password authorized the operation. With `NOPASSWD`, the explicit
command required no input. Installation and removal both passed OpenSSL
verification under both policies. Repeated requests needed no approval.

The real Red Hat utility and deployed domain rotation remain unverified.
