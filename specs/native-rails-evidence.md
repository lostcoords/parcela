# Installed Rails streaming on Linux

## Linux x86-64 on 19 December 2026

Both runs of the [N2 workload](native-ingress-contract.md#verification-and-operating-budgets) passed. Bob's 100 supervised start/stop cycles took 89.2 seconds in the first run and 108.6 seconds in the second. In each run, Chromium and Brave applied 12 Vite source edits without reloading or reconnecting. The edge and Alice's supervisor kept their PIDs. The Vite WebSockets, both Vite and Rails event streams and the persistent HTTP/2 connection stayed open. Each browser saw Bob's process while it was running and a non-cacheable 503 after every stop.

The second run passed all 15 groups, including explicit checks on the form token and both Host values. Chromium 155.0.8059.84 received 1,075 consecutive Rails events. Brave 1.98.60 (Chromium 156.0.8078.48) received 1,073. Each stream opened once, with no error or sequence gap. Both browsers used their own test NSS profiles and rejected the untrusted CA before importing the guest's public root.

The native candidate was based on `52982be8`. The test used Linux 7.2.11, QEMU 11.1.4 with KVM, Ruby 3.4.10, Rails 8.1.4.1, Puma 8.2.0 and Vite 8.4.4.

## A service exits between reports

A two-listener regression failed at `227d73ee`. The API closed its socket
while its owner still reported both services ready. The agent withdrew
the web service too. At `877512b3` the same test preserved the web
service's handle through both the old report and the next degraded
report. Named port ownership and listener identity checks still apply.

At `7ead9674` the installed Chromium dashboard kept the original Rails
Live stream through a Vite restart, a Vite exit with code 23 and recovery.
The test checks for fresh events after each transition and rejects
reconnection. In the separate two-account workload, Chromium and Brave
received 905 and 903 events respectively over 100 cycles in 90.4 seconds.
Both browsers applied all 12 edits. There were no page reloads or WSS,
SSE or HTTP/2 reconnects.

## One login and two Git worktrees

With the `317a3c30` Linux x86-64 core archive and the `680f16f3` fixture,
a detached sibling of the same Git checkout started and stopped 100 times
in 89.5 seconds. The two checkouts had separate workspaces, names and data.
They shared a single account agent. The edge and the first supervisor kept
their PIDs. Chromium and Brave applied 12 Vite edits apiece. Their Rails
streams delivered 894 and 896 consecutive events. Neither page reloaded.
The original WSS, SSE and HTTP/2 connections survived all 100 cycles.

Both browsers also exercised B8. Each saved files and a live SQLite
database in WAL mode, restored the snapshot into a stopped Git sibling,
checked that a second restore could not overwrite data, and reviewed
a retry after setup was interrupted. These are local Linux owner actions.

The `161dae782944` core archive repeated this test with matching source
and guest scripts. The 100 cycles took 90.6 seconds. Both browsers saw
906 consecutive events and all 12 edits without reconnecting or reloading.
The two snapshot and restore checks also passed.

## Independent service links and recovery

The installed build at `73a0f33b9075` passed 16 groups on Linux x86-64.
The dashboard in Chromium and Brave presented the approved `web` URL first,
even though `rails` sorts before it. After a controlled Vite exit with
code 23, the workspace became unavailable. The dashboard retained **Open**
and **Copy URL** for the published Rails service. The browser opened the
form successfully. Restarting Vite preserved the Rails process and restored
the main link.

The following 100 start and stop cycles under a second account took
89.0 seconds. The edge PID stayed the same. The two Rails Live streams
delivered 890 and 889 events. Each browser applied all 12 edits without
a page reload or a WSS, SSE or HTTP/2 reconnect.

## Reproduce N2 in the browser guest

Use the [Arch Linux browser guest prerequisites](native-installation.md#reproduce-the-linux-check) and a matching x86-64 Arch build environment. The builder needs the packaged Ruby, RubyGems, GCC, binutils, Make, glibc and Linux headers, zlib, libxcrypt, GMP and libatomic. Bundler prepares archives only. From the repository root, with the paths of the signed packages in the variables below, run as an ordinary user.

```bash
(cd tests/fixtures/hmr && npm ci --ignore-scripts --no-audit --no-fund)
BUNDLE_IGNORE_CONFIG=1 BUNDLE_FROZEN=1 bundle cache --no-install \
  --gemfile "$PWD/tests/fixtures/rails/Gemfile" --cache-path "$PWD/target/rails-cache" --quiet
scripts/check-native-browser-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"

# Repeat N2 under one login with the signed Git package and its runtime dependencies.
scripts/check-native-browser-vm --sibling "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL" "$GIT_PACKAGE" "$ZLIB_NG"
```

The default run cycles Bob's checkout. The separate `--sibling` run creates a Git repository and a detached worktree at the same commit inside the guest. Alice runs both. The test checks their registered Git revisions, distinct workspace IDs and names, and the checkout path each setup hook writes to its own data directory. Each of the 100 stops targets the sibling's ID with `down --if-run` and the run ID from that start. Alice's original run, agent and supervisor must survive every stop. Both modes check the systemd edge PID and use the same browsers, streams and edits.

The signed test inputs were the December Arch bootstrap, Python 3.14.8-1, sudo 1.9.17.p2-7 and OpenSSL 3.6.5-1. The VM builder checks the Arch signatures and stages root-owned compiler and runtime files. It copies only the 44 gem archives named in the [fixture lockfile](../tests/fixtures/rails/Gemfile.lock) and checks their SHA-256 digests before boot. Inside the RAM-only VM, Alice builds the extensions offline. No developer gem installation, browser profile or host trust store enters the guest.

## What the test observes

The installer provisions a systemd edge on port 32443 and enrolls Alice and Bob. Alice runs Vite and a [Rails app on Puma](../tests/fixtures/rails/app.rb) as separate supervised services in one checkout. Each service receives its own HTTPS origin and leased loopback port. Bob starts and stops the other checkout 100 times.

Each browser submits a Rails form with a forgery token, follows a 303 to the exact HTTPS receipt URL and reads its own saved value from the encrypted session. The test checks the Secure, HttpOnly, host-only session cookie and its absence on Vite. It checks the decoded Rails route parameter and exact original URL for `/api/a%2Fb%20c?code=x%2By&code=two+words`. On Puma's leased guest loopback port, the same health request must return 200 with the Rails Host and 403 with Vite's Host.

Both browsers open an `ActionController::Live` event stream before Bob starts. Each event carries the Puma process ID and a consecutive sequence number in its data and SSE ID. The [browser checks](../tests/fixtures/hmr/rails-installed.mjs) fail on any gap, error or second open. The [cycle driver](../tests/fixtures/hmr/hmr-installed.mjs) checks progress through source edits and verifies the original Puma PID and its supervisor at both ends of the run.

This local N2 test covers parts of B9. It does not exercise late sharing, remote clients, macOS installation, Rails Action Cable or resumption with Last-Event-ID.
