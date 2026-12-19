# Parcela

Workspace organization, supervised project commands and named HTTPS.
Use jj for version control. Preserve unrelated work and never use mutating Git commands here.

- Follow docs/AGENTS.md for the site. After a UI kit upgrade, refresh it with `cd docs && bin/rails g lostcoords_ui:agents`.
- Read docs/app/views/pages/architecture.html.md and specs/native-ingress{,-contract,-urls}.md before architecture changes. The approved native design supersedes the v0.14 architecture.
- Keep the released CLI working on Caddy during development. Extend the isolated Rust ingress. No runtime backend switch or fallback. Replace the released backend only after the mandatory gates pass on Linux and macOS. Gate each optional integration separately.
- One administrator-provisioned installation owns exact loopback HTTPS on 1443 by default. A dedicated edge handles TLS and admission. Keep the issuer separate. Run project commands and dashboard controls only as the enrolled OS user. Never trust a project-supplied route, UID, command for the edge or certificate.
- Keep project commands and data policy in configuration. No framework assumptions in core. Keep worktree identity, data ownership and public origins independent of display names.
- Native runs start local. Only an explicit grant on a healthy endpoint may share it. LAN, one embedded tailnet device and VM reviews are separate opt-ins. Never use Funnel, modify a host's Serve rules or fall back to host execution for a PR.
- Permit one external audience per endpoint. A candidate URL is a launch input. Require explicit withdrawal before switching. Retain a failed advertisement's name and report it privately. Never delay other route renewals to finish SDK cleanup.
- Linux `native-headless` runs an explicitly approved account agent at boot. The optional `native-tailnet` build includes it, plus one embedded device for the installation. Keep dashboard passkeys in each owner account. Check the paired peer on the current channel before committing an operation. App pairing and preview consent remain independent.
- For private access changes run `transport/tsnet/check --edge`, `auth/passkey/check --browser`, the real archive installation check and the three `scripts/check-native-device-vm` modes in [the private access guide](specs/native-private-access.md). Keep the synthetic guest archive and its private issuer out of production builds.
- The Linux `native-lan` candidate requires an explicit private interface and account permission. Run `scripts/check-native-lan` and both isolated `scripts/check-native-lan-vm` modes for sharing changes. Keep owner controls available during overload and report outstanding discovery withdrawals.
- Never take over listeners, install trust, expose services, change system jobs or delete source or data implicitly. Native trust requires an explicit terminal `parcela trust` and OS approval. No trust on startup. Keep control credentials and commands off app origins.
- Test live processes only in disposable directories with isolated state and explicit test ports. Set `PARCELA_NO_TRUST=1` for terminal tests. Test installation and system trust only in disposable guests. Use an authorized disposable network for sharing and verify withdrawal, including mDNS and any reference Serve rules.
- Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and `scripts/check` for code changes. Run `scripts/check-native` for the candidate (Clippy, native library tests and the forwarding fixture with a Caddy invocation trap), plus the relevant live checks. See specs/native-ingress-evidence.md for the opt-in guests and browser tests.
- No GUI focus, clipboard changes, test audio or system-wide input. No push, deployment or live cutover without separate approval.
- Record real results and unverified cases against the gate IDs. Docs, mocks and skipped tests are not runtime evidence.
