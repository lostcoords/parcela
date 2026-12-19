# Late sharing on a running project

[PARC-101](https://vostro.lostcoords.com/i/lostcoords/PARC-101) covers [B9](native-ingress-contract.md#process-data-and-recovery). The fixture separates the names an application is prepared to serve from the live permission to reach it.

## Linux x86-64 on 19 December 2026

The offline guest passed with the candidate based on `7a62148f`. It used Linux 7.2.11, QEMU 11.1.4 with KVM, Chromium 155.0.8059.84 and Brave 1.98.60 (Chromium 156.0.8078.48). The application versions were Rails 8.1.4.1 on Puma 8.2.0 and Vite 8.4.4.

Both browsers submitted the local and private Rails forms, followed the exact 303 redirect and read their own encrypted session via the escaped API path. A separate trial reached Rails through a valid private grant and returned the middleware's marked 403 for an unknown Host. Revoking one visitor closed its Rails stream while the other visitor continued receiving events.

Both browsers applied six Vite edits over the private WebSockets. After Chromium lost access, Brave applied the seventh edit. After full withdrawal, both local tabs applied the eighth. The original local WebSockets and event streams remained open. The application PIDs and verified listener identities remained unchanged.

## Reproduce in the offline Linux guest

Use the signed archives and caches from the [Rails browser guest](native-rails-evidence.md#reproduce-n2-in-the-browser-guest). Run as an ordinary user.

```bash
scripts/check-native-browser-vm --late "$BOOTSTRAP" "$PYTHON" "$OPENSSL"
```

The builder adds the Linux test binary with the `tailnet-fixture` feature. The [test driver](../src/environment/native/tests/late.rs) refuses to run outside a marked guest with only loopback. It runs as Alice and starts a real native supervisor in a disposable checkout. It pins both application listeners and verifies each backend connection. The candidate CLI, installer and account sessions are outside this test.

Each process receives its local name and just its own exact candidate. [Vite](../tests/fixtures/hmr/app-installed.mjs) derives its host list from `PARCELA_CANDIDATE_ORIGINS`. [Rails](../tests/fixtures/rails/app.rb) adds `PARCELA_CANDIDATE_HOSTS` to `config.hosts`. Both frameworks keep their normal host checks. Authorizing a browser cannot update the host list of an already running process.

## What the browsers must prove

The [browser driver](../tests/fixtures/hmr/check-late.mjs) uses separate temporary NSS profiles for Chromium and Brave. It checks that private TLS fails before sharing. Each browser first opens both local applications on port 34567. Only one service at a time receives a private publication. Its sibling must still fail the private TLS handshake.

For each publication a browser must request access, the driver must match its code and peer, and the browser must redeem approval. The driver first publishes an extra hostname that Rails never received. The browser must reach Rails and see the fixture's marked Host rejection. A pairing denial also has status 403. The marker distinguishes the two for this fixture. A generic application status alone cannot diagnose the cause.

For the configured Rails origin, each browser must submit a form with its forgery token, follow the HTTPS redirect, read its session through the encoded API path and keep its local order intact. Revoking one visitor must close only that private event stream. Withdrawal must close the other.

For Vite, the driver first checks the app's loopback port directly. The candidate Host must succeed and the Rails Host must return 403. In the browser, document identity, WebSocket address, socket count, DOM edits and event sequences must agree. One browser loses access before the other. Both local pages must keep updating after withdrawal. The server checks the original listener identities throughout. The browsers also compare the application PIDs before and after each publication.

## Why the socket check matters

The initial fixture closed its relay when the HTTP server task returned. On a successful upgrade the WebSocket takes over that connection. Vite attempted a second connection directly to its backend, which the guest's browser rules refused. An isolated Chromium reproduction confirmed the app received the upgrade but never delivered a source edit. Keeping the relay open until the socket closes delivered the edit over the original private WSS origin. The check rejects any direct fallback, extra socket or page reload.

## Scope

The guest has no network adapter. The browser maps the reserved `.dev.example` test names to a loopback adapter on port 34568. The adapter supplies a synthetic peer and destination to the private TLS listener. Browser TLS, SNI, HTTP, WSS and application traffic are real. A private test pipe stands in for the signed-in owner's dashboard. No device enrollment, live DNS, physical second device, LAN, mDNS, operator certificates, signed-in owner approval or installed sharing command is exercised. Gate E remains closed.
