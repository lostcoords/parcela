# Installed Linux ingress budgets

[N6 and N7](native-ingress-contract.md#verification-and-operating-budgets) exercise the installed native candidate on loopback. Run the following as a non-root user on an Arch Linux KVM host. Supply the Arch bootstrap and packages with adjacent `.sig` files from the same release set.

```sh
scripts/check-native-budget-vm "$VM"/archlinux-bootstrap-x86_64.tar.zst \
  "$VM"/python-*.pkg.tar.zst "$VM"/sudo-*.pkg.tar.zst \
  /var/cache/pacman/pkg/openssl-3.6.5-1-x86_64.pkg.tar.zst
```

The guest kernel needs fanotify permission events for the blocked file check. To test an existing core archive, put `--archive "$CORE_ARCHIVE"` before the bootstrap path. By default the harness verifies the signatures and builds `cargo build --locked --bin parcela --release`. It boots a RAM-only systemd guest with no network adapter, shared disk or host ports. All installation, account creation and removal happen inside the guest. The client verifies the exact leaf name with the guest's exported CA. No system trust is added. The installed listener pair uses port 32443 and the backend range is 28000–28100.

## Rig

On 19 December 2026 the executable used the Rust sources at `560cd313` with rustc 1.95.0. The host was an AMD Ryzen 7 5800X with 32 GiB of RAM. QEMU 11.1.4 with KVM provided four host-model vCPUs and 3 GiB to the Arch Linux x86-64 guest running Linux 7.2.11-arch1-1. The HTTP/1.1 client and threaded backend used Python 3.14.8 and OpenSSL 3.6.5. The installer enrolled two real users, Alice and Bob, each with a 32-stream quota and two run slots.

| Input | SHA-256 |
| --- | --- |
| Arch bootstrap | `9aae9261f3cbbbec396f73ca0173834f0f451e33679ad753f1a80a0dec7eeb0c` |
| Native release executable | `3332dadd8c85ff09494c272971605c29830bb31353edd467d633ca6de1368fb9` |

## N6 · Quota and stop fairness

Bob keeps one SSE response and a second connection for requests across all three samples. Each sample sends 600 requests at 10/s for 60 seconds. Each response must contain Bob's UID. Once per second, a separate client checks the published route, run, owner, agent and last renewal. Alice holds 32 stalled HTTP responses throughout each loaded sample and must receive HTTP 429 on excess requests.

The final sample also starts and stops a second Alice checkout. Every startup runs a worker health check with a measured delay of at least one second. The newly published route must reject a request with 429 while the quota is full. After a generation-checked stop, the same connection must receive 503. The test times Alice's own stop and observes the end of all held responses. It verifies released quota by filling all 32 slots again and rejecting request 33 for each account after teardown.

Both loaded p99 values must be below twice that run's unloaded p99 plus 10 ms. All values below are milliseconds.

| Run | Unloaded | Quota | Quota with mutations and probes | Limit |
| --- | ---: | ---: | ---: | ---: |
| Initial | 2.687 | 15.790 | Stopped at first miss | 15.375 |
| Instrumented repeat | 18.503 | 4.102 | 2.519 | 47.007 |
| Scheduled quiet interval | 2.617 | 2.523 | 2.678 | 15.234 |

The initial run missed by 0.416 ms. Maximum dispatch delay went from 0.57 to 10.69 ms, so the client also experienced scheduling delays. This does not identify the cause. Both samples completed all requests and 60 renewal checks. Alice's 32 streams ended within 490 ms of invoking stop. Subsequent runs log the seven slowest requests and aggregate vCPU steal time per phase. They collect both loaded samples and teardown evidence before enforcing the unchanged limit.

During the instrumented repeat, Linux reported 4,380 ms of CPU steal time in the unloaded phase and 420 ms during quota saturation, summed over four vCPUs. The unusually slow unloaded sample raised the relative limit. With overlapping team builds and other guest checks paused, the three phases recorded 40, 30 and 150 ms of CPU steal time. Both complete runs passed.

Each complete run returned 1,800 correct responses, passed 180 renewal checks and completed 38 publication and withdrawal cycles. Bob's persistent connection received 744 consecutive events in the repeat and 743 in the quiet interval. Each loaded phase rejected all 60 once-per-second excess requests plus checks at the beginning and end. Each of the 38 new publications also returned 429 before stop and 503 afterwards.

In the quiet interval, the shortest worker check took 1,001.55 ms. Alice's stop and drain took 469.23 ms under quota and 317.24 ms after the mutation phase. After both users reacquired and released all 32 slots each, open descriptors returned to their idle counts of 15 in the edge and 10 per agent.

## N7 · Latency, memory and cancellation

After 50 warmups per path the test times 1,000 requests on a single direct app connection and 1,000 on a single verified HTTPS connection. It reports nearest-rank percentiles and checks the difference in p95 against 5 ms. The direct path uses the same Host header.

Each full upload and download carries 256 MiB in position-marked 64 KiB blocks. The client pauses 4 ms every MiB. A second transfer in each direction pauses for 250 ms at 128 MiB, confirms that the backend has not finished, then closes. The backend records its byte count and monotonic time at EOF or write failure. The test sums the Linux peak resident sizes (`VmHWM`) of the edge and Alice's agent and subtracts their combined pre-transfer RSS. Peaks can occur at different times and include earlier work. This gives a conservative observed increase. The harness also checks descriptor counts after each transfer.

The RSS limit is strictly below 32 MiB. Cancellation times measure from the client close to the backend observing EOF or a failed write.

| Run | Direct p95 (ms) | Edge p95 (ms) | Added (ms) | Peak increase (KiB) | Upload cancel (ms) | Download cancel (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Instrumented repeat | 0.301 | 1.527 | 1.226 | 1,044 | 0.391 | 0.527 |
| Scheduled quiet interval | 0.158 | 0.988 | 0.830 | 868 | 0.383 | 0.500 |

Both runs returned to 15 descriptors in the edge and 11 in Alice's active agent after each transfer. On cancellation the backend received exactly 128 MiB on upload. It reported 134.25 MiB and 133.5 MiB of completed block writes respectively on download, including bytes queued in the transport. Neither stalled download finished in the background.

## Scope

This run covers installed Linux loopback HTTP/1.1 with explicit CA verification. The measurements do not establish all possible queue bounds, HTTP/2 behavior, sharing or browser-grant revocation. The released v0.14 same-rig comparison, macOS and other architectures remain separate checks.

## Integrated rerun at 31998a8d

On the same rig, 19 December 2026, the quiet baseline p99 was 2.261 ms.
With 32 held streams it measured 2.147 ms for the other account and
2.872 ms with 38 concurrent start and stop cycles. The limit was
14.522 ms. The client received 1,800 valid responses and 743 consecutive
events. The longest stop and drain took 470 ms, rounded up. Descriptor
counts returned to their original values for all three processes.

For 1,000 warm requests, p95 was 0.157 ms direct and 0.872 ms through
the edge. The 256 MiB upload and download added at most 1,028 KiB on
this sample. Both disconnect checks completed in under 1 ms. These
measurements cover the installed Linux loopback path only.

## Launch record checks at d65b7636

Two live workspaces belonging to the same account ran together. The
fixture separately changed one launch's endpoint list, binding and boot
record. Status refused to report it as ready, a restart could not use
the changed record, and the sibling continued serving requests.

Bob's p99 was 2.167 ms unloaded, 2.018 ms with Alice holding 32 streams
and 2.681 ms during concurrent mutations. The limit was 14.335 ms. The
client received 1,800 valid responses and 744 events. Across 38 cycles
the slowest stop took 697 ms rounded up. Descriptor counts recovered.

For 1,000 warm requests the direct and proxied p95s were 0.206 and
1.176 ms. The 256 MiB transfer checks added at most 1,040 KiB on this
sample. Both cancellation checks completed in under 1 ms.

## Independent checkout recovery at d0527e29

A blocked checkout had previously stalled the dashboard for four seconds under an installed test. The replacement gives status reads a shared time budget and retains at most one pending read per checkout. A controlled worker delay returned `status_unavailable` for the slow checkout. A sibling remained visible and both returned after the delay. A separate worker test covered renewal. These tests do not reproduce an actual blocked filesystem after the fix.

On the installed Linux fixture without the injected delay, Bob received all 1,800 responses and 743 events. The unloaded p99 was 2.167 ms. The samples with quota exhaustion and with concurrent mutations measured 3.153 and 2.690 ms against a 14.335 ms limit. The test completed 38 mutations and descriptor counts returned to baseline. Across 1,000 warm requests the p95 was 0.164 ms direct and 0.905 ms through the proxy. The largest observed RSS increase across both transfers and cancellation checks was 1,112 KiB.

## A blocked file in the installed pilot build

On 20 December 2026 UTC, `scripts/check-native-budget-vm --archive`
exercised the Linux x86-64 core at [`223c49e3892e`](native-ingress-evidence.md#linux-candidate-at-223c49e3892e).
The guest used Linux 7.2.11, four virtual CPUs and 3 GiB of memory.
The executable matched Tower. The two test accounts and their data
existed only in the guest.

The guest used Linux fanotify to block reads of one checkout's
`run.json` beyond a five-second route lease. The dashboard
returned the slow row as `uncertain` with reason `status_unavailable`
and no endpoints. Two reads took 246.8 and 50.0 ms. The slow route
returned 503. A second checkout under the same account served requests
across seven fresh renewals. Its oldest sampled proof was 406 ms old.
After the guest released the file, the dashboard took 46.1 ms to report
both ready. Neither checkout needed a new run or process.

The two N6 samples below used the same executable and thresholds.
Times are p99 in milliseconds. Each row covers 1,800 requests and a
continuous event stream.

| Host conditions | Unloaded | Quota | Quota with mutations | Limit | Result |
| --- | ---: | ---: | ---: | ---: | --- |
| Concurrent host work | 2.833 | 14.060 | 22.819 | 15.667 | Failed |
| Repeat after host work ended | 2.527 | 2.293 | 2.282 | 15.053 | Passed |

The guest counted 17,190 ms of aggregate vCPU wait in the first
mutation sample and 100 ms in the repeat. Both runs kept the stream
and returned to the original descriptor counts. The first stopped at
the latency assertion before the blocked-file check. The repeat passed
that check and N7. Across 1,000 warm requests, p95 was 0.173 ms
direct and 0.919 ms through the proxy. The largest measured memory
increase was 1,156 KiB.

The quieter run passed. The candidate missed the latency target
under heavy host contention.

## Local scaling diagnostics for N6 and N7

Run from the checkout with Node 24 or newer and jj. These opt-in tests
use disposable state, loopback ports and a test certificate trusted only
by the fixture client. No installation is needed. Run one at a time and
record host load. The runner uses the physical path to the temporary
directory so SQLite can open the catalog without following symlinks.

```sh
scripts/check-native-latency
```

- **Warm requests** starts each direct HTTP and HTTPS pair together. It
  measures 1,000 pairs on one client, 1,000 across eight clients and 400
  across eight clients with a 40 ms application delay. Each worker keeps
  one connection per path. The paired difference subtracts the direct
  elapsed time from the HTTPS time for each successful pair before taking
  percentiles. For the slowest successful HTTPS pair it also reports time
  to response headers and total time on both paths. This preserves the
  matching direct observation even when the two maxima occur far apart.
  Each HTTP workload prints CPU availability and load averages at startup.
  Failures and reconnects fail the run.
- **Sibling worktrees** holds 12 local routes on one account by default.
  Four separate directories model two projects with two checkouts each.
  Set `PARCELA_TEST_PROJECTS=4` for eight checkouts and 24 routes. Each runs its
  own web, API and asset server in separate process groups. One client per
  active route makes 100 timed requests after warmup. The second phase
  targets 50 probes per second on one route, first alone and then alongside
  four workers on another project. A separate pass runs four concurrent
  HTTP/2 streams over one TLS connection. Finally the test withdraws one checkout
  and checks every original HTTPS connection, including the 21
  unaffected services in the larger workload. Every live response must
  contain the expected service identity.
- **Workspace renewals** creates two real jj repositories and their sibling
  workspaces. It registers four checkouts in one account catalog, launches
  two HTTP services per checkout with the run supervisor code and checks
  all eight publication handles over 25 scans. The supervisor graphs run
  inside one test process. The edge acknowledgment is simulated.

The two HTTP workloads exercise native TLS, admission, HTTP/1.1 forwarding,
owner locks and verified loopback sockets. They now open a private Unix
listener, use kernel peer credentials and send the production data frames
and proofs. The two peers run inside the same test process. Control sessions,
registrations and heartbeats are synthetic. The renewal test covers
registration independently. None of these runs
establishes installed two-account fairness, Rails latency, or the 256 MiB
transfer and memory requirements of the full gates.

### Controlled contention

The default runs do not generate background load. These options apply
only to the disposable test processes. Run each on its own, record the
host load and alternate the order of the builds under test.

```sh
PARCELA_TEST_PROJECTS=4 scripts/check-native-latency
PARCELA_P95_BUDGET_MS=5 scripts/check-native-latency --cpu 4
PARCELA_TEST_TCP_PAIRS=600 scripts/check-native-latency
scripts/check-native-rails --cpu 4 assets
```

`--cpu N` starts N CPU workers in the Node driver, up to the smaller of
16 and the available CPU count. They run only during the HTTP workload
and terminate with the driver. A 150-second worker deadline invalidates
a longer trial. The installed modes reject this flag. For socket pressure,
`PARCELA_TEST_TCP_PAIRS` holds 1–1,024 idle connection pairs on an
ephemeral loopback listener in the Rust HTTP fixture. Allow two spare
file descriptors per pair. The fixture sends no bytes over these sockets
and closes them on exit. Neither option changes the jj renewal test.

The single-route warm test and both Rails pairs modes emit
machine-readable rows. `PARCELA_P95_BUDGET_MS` checks the difference
between HTTPS and direct p95. `PARCELA_PAIRED_P95_BUDGET_MS` separately
checks p95 of matched HTTPS minus direct observations. Both use nearest
rank and compare unrounded measurements. The warm test checks each
worker and app-delay combination separately.

### macOS TCP table cost

Run `scripts/check-native-latency --tcp-table` separately on macOS.
It measures 500 individual copies of the system TCP table into a
preallocated buffer and times the production parser with no bound port
selected. The probe emits aggregate counts and timings only. Compare
thread CPU time with elapsed time on the same host. A generation
conflict counts as one unstable copy. The live verifier retries these
copies within its deadline. The probe does no retries, descriptor
checks, TLS or IPC.

### Rails importmap and browser checks

Install Rails, Propshaft, importmap-rails, turbo-rails and Puma for the
Ruby already on PATH. The harness starts two disposable apps with empty
homes and distinct module contents. Their listeners bind only to
127.0.0.1 on ports selected by the kernel. The host needs Node 24 or later.
The browser check also needs Playwright in `docs/node_modules` or
`PARCELA_PLAYWRIGHT_MODULE` and its headless Chromium, or an explicit
`PARCELA_CHROMIUM_EXECUTABLE`. Chromium gets a temporary profile with
the fixture certificate's public key pinned for that process only.

```sh
scripts/check-native-rails assets
scripts/check-native-rails unpooled
PARCELA_P95_BUDGET_MS=5 scripts/check-native-rails --cpu 4 pairs
scripts/check-native-rails browser
```

Run one command at a time. Compare the pooled and unpooled runs in both
orders on the same host. The unpooled control opens and verifies a new
upstream for every request with the **same build**. This isolates the
effect of reuse. It cannot establish results for a different binary.

The `pairs` workload runs two real Rails processes simultaneously.
Each origin receives 50 warmup pairs followed by 1,000 measured pairs
on unchanged connections. It uses the installed-pairs client and the
same two optional budgets, checked independently for every origin.

The asset driver reads Rails' rendered importmap, fetches 16 or 64
Propshaft modules with 1, 4 or 8 clients, and checks each response body.
Each row starts direct and HTTPS batches together against one Puma
process. The batches progress independently, so a percentile difference
compares distributions. The two samples at an index may start at
different times. Cold batches create a new connection per asset with no
TLS resumption. Warm batches retain the client sockets, repeat the same
imports, then request a single asset repeatedly. An extra serial batch
after 3.2 seconds covers expiry of the three-second idle upstream.

JSON rows report batch elapsed time, p95 TCP connect and full TLS
handshake, time from request start and request write to parsed headers,
total latency, peak, first request, status counts and client socket reuse.
Absent phases are null. A failed response, unexpected reconnect, wrong
module, or resumed cold session fails the check. The Rust profile reports
microseconds across the entire run. On native.7, `first_check` measures
the complete first verification on a separate authenticated channel.
`retained_channel` measures subsequent verifications on that same
channel. Both contribute to `reuse_total`. For reuse, `edge_to_service`
includes admission and dispatch, plus channel setup on the first check. `worker_queue` ends
when blocking work begins. The two owner checks surround the listener
scan and the original accepted descriptor check. `reuse_total` spans
the full data-channel exchange until proof arrives. `new_connect_verified`
includes TCP connect, acceptance and verification. On native.7 it also
includes both owner checks on the same blocking jobs. Percentiles for
different stages need not identify the same request.

The browser runs one cold visit followed by a reload alongside the
second project's cold visit, then two simultaneous Turbo visits in each
direction. It checks module and CSS delivery, site identity, HTTP/2 on
the initial HTTPS visits and continuity of the JavaScript context.
Set `PARCELA_RAILS_BUDGET_MS` for a calibrated per-visit HTTPS ceiling.
The default 10-second ceiling catches stalls. The browser runs direct and
HTTPS trials consecutively, without sharing cache state between them.

#### Compare two installed builds

Use two fresh copies of the same disposable guest, with the intended
binary installed and an enrolled owner. Use a disposable guest for
installation tests. Copy the same fixture and driver to both guests.
From the repository root in each guest, as that owner, run

```sh
fixture=$(mktemp -d)
fixture=$(cd "$fixture" && pwd -P)
cp tests/fixtures/rails-latency/app.rb tests/fixtures/rails-latency/parcela.yaml "$fixture/"
export PARCELA_NO_TRUST=1
(cd "$fixture" && parcela up)
scripts/check-native-rails installed "$fixture"
scripts/check-native-rails installed-browser "$fixture"
PARCELA_P95_BUDGET_MS=5 scripts/check-native-rails installed-pairs "$fixture"
(cd "$fixture" && parcela down)
```

The installed driver checks the fixture files, CLI, edge and user service
versions and current owner status. It uses the published hostname and
direct port, and verifies the leaf against the installation's root for
this client only. Keep the version line with the JSON results. Discard
each guest afterwards. A single installed fixture has 25 batches.
Only the in-process harness supplies the extra Rust timing profile.

The installed browser trial uses two cold browser contexts for one
origin. The paired trial starts direct and HTTPS requests together on
`/up`, waits for both and repeats. Each client keeps one connection over
50 warmups and 1,000 measured requests. The fixture allows 2,048
requests per connection, since Puma 8.2.0 otherwise closes after 999.
Any unexpected reconnect fails the check. The optional budget compares
HTTPS p95 minus direct p95, independently of the p95 of paired
differences. A nonzero result must still be followed by fixture shutdown.

### macOS arm64, 22 December 2026

The following early measurements used socket pairs without peer
authentication, before the data-channel fixture above was introduced.


Release builds used Rust 1.95.0 and Node 26.5.0. The baseline applied the
same paired workload to the forwarding code at `91cb663b`. The run order
was baseline A, candidate A, scaling, renewals, candidate B, baseline B.
Host load changed substantially. Direct and HTTPS requests were paired
within each run, but the builds ran at different times. Both paths shared
the test server and the client event loop.

| Clients | App delay | Build | Direct p95 (ms) | HTTPS p95 (ms) | Paired difference p95 (ms) | HTTPS errors |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 0 ms | Baseline A | 5.91 | 53.88 | 45.25 | 0 |
| 1 | 0 ms | Candidate A | 1.33 | 16.93 | 15.45 | 0 |
| 1 | 0 ms | Candidate B | 0.19 | 1.58 | 1.46 | 0 |
| 1 | 0 ms | Baseline B | 0.23 | 6.65 | 6.48 | 0 |
| 8 | 0 ms | Baseline A | 27.92 | 165.12 | 153.22 | 2 |
| 8 | 0 ms | Candidate A | 0.86 | 11.55 | 11.04 | 0 |
| 8 | 0 ms | Candidate B | 0.48 | 2.18 | 1.92 | 0 |
| 8 | 0 ms | Baseline B | 21.22 | 92.82 | 86.41 | 0 |
| 8 | 40 ms | Baseline A | 66.99 | 196.27 | 132.55 | 1 |
| 8 | 40 ms | Candidate A | 41.64 | 48.86 | 8.27 | 0 |
| 8 | 40 ms | Candidate B | 41.30 | 43.01 | 2.99 | 0 |
| 8 | 40 ms | Baseline B | 56.95 | 134.75 | 87.00 | 0 |

Baseline A failed with three 502 responses during repeated changes to the
kernel TCP table. The percentiles exclude those failures. The two baselines
opened 4,799 new upstream sockets in the measured phases. All 4,800 candidate
HTTPS probes completed on warmed sockets without opening another connection.
Candidate A still exceeded the proposed N7 5 ms added p95 target on the
single-client path. Candidate B met that latency target. Neither test
reproduced a 16-second delay.

| Active routes | Requests per second across all routes | Per-route p95 (ms) | Per-route p99 (ms) |
| ---: | ---: | ---: | ---: |
| 1 | 260.2 | 4.75 | 7.56 |
| 4 | 696.8 | 7.21–7.39 | 8.41–15.32 |
| 12 | 2030.8 | 7.21–8.12 | 9.10–17.71 |

All 1,700 measured requests in these three phases reused an app connection.
The quiet service reached 50.4 requests/s in both phases. Its p95 rose
from 4.08 to 5.35 ms and p99 from 4.33 to 13.06 ms while four busy workers
ran on a different project. All three withdrawn routes returned 503 and
the other nine returned the expected bodies on the original connections.
This is a same-account contention check. N6 still requires independent
OS accounts and the quota, mutation and blocked-probe phases.

All 25 renewal scans kept the eight original service handles across
four jj workspaces. Median elapsed time was 11.08 ms, p95 was 18.90 ms
and the maximum was 20.09 ms. The observation deadline was 200 ms.

A later full run of `scripts/check-native-latency` included the multiplexed
client. All 400 requests across four concurrent HTTP/2 streams reused
upstreams, with p95 1.27 ms and p99 1.57 ms. In that run the 12-route
workload reached 7,373 requests/s and per-route p95 ranged from 2.03 to
2.30 ms. This variation between short runs is one reason to keep the
per-route numbers alongside the total. The figures do not establish a
sustained capacity limit.

#### Loaded Mac repeat, local native.5 build

The 12-CPU host had a one-minute load average of 48.33 at the start of
the multi-route test and 48.22 at the start of the paired test. All 2,400
pairs completed with no new upstreams. The last two columns refer to
the same pair, selected by the highest HTTPS elapsed time in each phase.

| Clients | Delay (ms) | Direct p95 (ms) | HTTPS p95 (ms) | Paired difference p95 (ms) | HTTPS peak (ms) | Matching direct (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 0 | 1.62 | 10.06 | 8.88 | 58.73 | 6.66 |
| 8 | 0 | 9.60 | 29.18 | 18.24 | 125.99 | 0.95 |
| 8 | 40 | 45.73 | 56.93 | 14.19 | 85.15 | 41.95 |

The single-client difference in p95 was 8.44 ms, above the N7 target.
At the 125.99 ms peak the client received headers at 125.93 ms. The
independent direct peak of 103.38 ms occurred on another request. These
client measurements cannot separate scheduling delay from proxy work.

The 12-route phase served 3,447 requests/s with per-route p95 of
5.04–6.56 ms. The quiet route's p99 rose from 24.07 to 26.70 ms under
contention. All 400 HTTP/2 streams reused upstreams. Withdrawal isolated
the three affected routes. The 25 scans over four jj workspaces and eight
services had p95 of 15.37 ms and maximum of 17.36 ms. These observations
add partial N6 and N7 evidence on disposable fixtures.

**Related checks.** On macOS, `scripts/check`, `scripts/check-native`,
`scripts/check-native-listener` and the headless Chromium dashboard fixture
passed. On the loaded repeat, two tests failed under default concurrency
(worktree removal preflight and the YAML alias time limit). Running
`scripts/check` with `RUST_TEST_THREADS=2 CARGO_BUILD_JOBS=2` passed both
and the full default suite without changing their limits. The native wire test covered 100 route cycles, 302 acknowledged
pings and SSE events, 27 HTTP cases and targeted withdrawal. The listener
test made 1,000 fresh verified Node cluster connections with seven open
descriptors before and after. An offline Linux arm64 container passed
18 focused HTTP, lease, quota, listener and timing tests. These results
are partial evidence for B5, N2, N5, N6 and N7. The installed Linux
x86-64 guest, fresh macOS provisioning and the two-user gates remain
unverified for this change.

### Installed Rails comparison on Apple silicon

On 22 December 2026 an existing Mac installation was upgraded from
0.14.0-native.4 (protocol 10) to local native.5 and native.6 builds
(protocol 11). The CLI, edge, user service and issuer versions matched
after each restart. Native.6 sets the macOS edge to launchd's
Interactive process type. The issuer plist stayed byte-identical.
Project scheduling, enrollment, trust fingerprint and HTTPS port
stayed the same. The existing project
restarted and returned HTTP 200 on its original HTTPS health endpoint.
Load tests targeted only a disposable checkout. This is one local upgrade,
outside the two-user installation and release gates.

The Rails 8.1.4.1 and Puma 8.2.0 fixture ran twice per version. The
fixture's keep-alive limit rose from 999 to 2,048 before the native.6
asset trials for the longer health check below. All asset batches were
shorter than either limit. Each run completed all 25 batches and
976 measured requests per path with no errors or unexpected client
reconnects. The 16- and 64-module warm
batches used an existing client connection per worker. All times below
are whole-batch milliseconds, direct / HTTPS. Load is the one-minute
host average at the start of the trial on a 12-CPU host.

| Build | Load | 16 serial | 16, four clients | 16, one repeated asset | 64 serial | 64, eight clients |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| native.4 A | 45.56 | 177 / 368 | 260 / 252 | 98 / 226 | 513 / 1,221 | 1,159 / 1,231 |
| native.4 B | 35.59 | 214 / 330 | 260 / 284 | 71 / 189 | 470 / 1,159 | 881 / 1,080 |
| native.5 A | 37.81 | 205 / 327 | 237 / 246 | 332 / 390 | 476 / 742 | 1,197 / 1,217 |
| native.5 B | 33.14 | 56 / 97 | 153 / 156 | 50 / 103 | 93 / 245 | 156 / 170 |
| native.6 A | 68.01 | 91 / 309 | 362 / 375 | 60 / 171 | 354 / 826 | 677 / 704 |
| native.6 B | 59.25 | 35 / 147 | 70 / 91 | 49 / 169 | 215 / 861 | 928 / 973 |

The serial 64-module batch added 689–708 ms on native.4 and 152–266 ms
on native.5. Under heavier load native.6 added 472–647 ms. The app
and both clients shared the Mac. Different host
loads, Ruby scheduling and changing direct times prevent attributing the
whole difference to the proxy. For cold serial batches of 16, full TLS
handshake p95 was 19.22 and 43.96 ms on native.4 and 5.80 and 4.89 ms
on native.5, and 11.15 and 3.86 ms on native.6. TLS session resumption
was disabled. On native.6 the 16 serial warm imports had p95 time to
response headers of 21.70 / 39.40 ms and 4.60 / 16.31 ms. For a single
repeated asset the same measure was 9.30 / 18.78 and 7.72 / 16.87 ms.

Headless Chromium loaded all 19 and 67 resources in the two initial
visits, then reloaded and completed Turbo navigation in both directions.
HTTPS used HTTP/2. Initial HTTPS ready times for 16 and 64 modules were
232 and 781 ms on native.4, 259 and 756 ms on native.5 and 163 and
581 ms on native.6. The native.6 reload took 18 ms and Turbo visits
took 31–63 ms. A separate two-project run with the native.5 test
binary passed on both origins with the final fixture. These samples
cannot establish a general improvement. After the second
native.5 asset run, the installed dashboard showed 128 of 128 responses
on reused upstreams. Dispatch p95 was 386 µs, connection verification
3.0 ms and app wait 26.9 ms.

#### Verification and IPC profile

Under the separate same-process data-channel workload, both pooled
and unpooled native.5 completed all 1,952 measured asset pairs. With
pooling, the 2,008 admissions including page fetches and warmups used
538 fresh connections and 1,470 verified reuses. Reuse p95 was 5.66 ms,
including 4.30 ms listener p95, 0.62 ms dispatch p95, 0.34 ms worker
queue p95, and under 0.15 ms p95 for either owner check. Fresh admission
p95 was 31.02 ms. With pooling disabled all 2,008 admissions were fresh
and p95 was 50.60 ms. The two workloads ran at different times.

Before the table allocation and retry changes, the pooled diagnostic
recorded one cold 502 and the unpooled diagnostic recorded two. Their
cause was not isolated. A separate 12-route run ended on a premature
HTTP/2 close. After the client started consuming each response body
alongside its headers, all 400 multiplexed probes passed including
the stream reset and body checks. The three withdrawn routes and nine
unaffected services returned their expected responses.

A separate warm run at load 47.32 used the authenticated Unix data
channel with a synthetic control session. Across 2,513 reused admissions,
listener p95 was 6.57 ms, dispatch 1.47 ms, worker queue 1.29 ms and
each owner check under 0.18 ms. The longest worker queue delay was
182.5 ms. The single-client distribution added 19.02 ms at p95. On
the 12-route test at load 46.21, throughput reached 428 requests/s.
Traffic on one project raised the quiet project's p99 from 33.54 to
46.53 ms. All 400 HTTP/2 probes reused an upstream.

#### Matched installed health checks

Puma initially closed the direct client at request 1,000. The fixture's
keep-alive limit was then raised for the paired check. Each row below
uses 50 warmups and 1,000 measured pairs on unchanged client connections,
with no TLS handshakes in the measured interval. The threshold applies
to the difference between p95s. The final columns show the same pair.

| Build | Load | Direct p95 (ms) | HTTPS p95 (ms) | Difference (ms) | HTTPS peak (ms) | Matching direct (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| native.5 | 23.59 | 21.11 | 29.13 | 8.02 | 186.16 | 181.77 |
| native.5 | 24.61 | 40.07 | 48.45 | 8.37 | 581.49 | 575.31 |
| native.5 | 25.91 | 23.29 | 29.36 | 6.07 | 180.01 | 178.74 |
| native.5 | 50.20 | 17.95 | 32.45 | 14.50 | 162.50 | 155.76 |
| native.6 | 71.48 | 10.30 | 33.53 | 23.23 | 251.31 | 197.32 |
| native.6 | 62.71 | 6.73 | 20.63 | 13.90 | 47.99 | 7.34 |
| native.6 | 66.57 | 5.75 | 18.07 | 12.33 | 36.46 | 6.05 |
| native.6 | 63.06 | 6.92 | 22.19 | 15.27 | 79.02 | 5.51 |
| native.6 | 48.70 | 6.55 | 17.11 | 10.56 | 41.02 | 3.98 |

**N7 remains open.** All nine trials missed the 5 ms target. The last
trial ran after the test suite finished. The dashboard's last 128
responses all reused an upstream. Dispatch p95 was 3.3 ms, verification
9.3 ms and app wait 6.4 ms. After the first native.6 trial those numbers
were 11.2, 16.5 and 13.9 ms with the same reuse count. Each stage has
its own distribution. The loads differed substantially between builds,
so the effect of changing the edge's launchd policy is unresolved.

#### Independent kernel measurements

The first TCP probe reserved 64 KiB above the kernel's size estimate.
The checked-in probe used 1 MiB of slack on the second run to allow
for growth. Both allocated before timing and completed all 500 reads.

| Load | Peak bytes | Unstable copies | Copy p95 (ms) | Thread CPU p95 (ms) | Parse p95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 49.33 | 2,212,784 | 140 | 7.20 | 6.55 | 0.144 |
| 45.77 | 1,357,520 | 21 | 3.76 | 3.66 | 0.042 |

The kernel copy alone exceeded the entire budget on the larger table.
These probes ran separately from the HTTP trials. They demonstrate the
cost of a fresh system-wide observation before any retry. Reusing a
completed snapshot for a later request would miss a listener replacement.

**Coverage.** B5, B6, N5, N6 and N7 have partial local evidence. The final
Mac build passed `scripts/check-native`, `scripts/check-native-listener`
and `scripts/check` with one test thread. An earlier two-thread run
exhausted the stable TCP table retry budget in a named-port readiness
test. That case passed individually and in the serial suite with the
same deadline. The local upgrade and the disposable Rails tests
do not cover a clean install, the two-user gates or Linux x86-64 release
checks. The temporary app was stopped and removed from the account.

### 23 December 2026 · native.7 on Apple silicon

These are opt-in release-mode fixtures on a 12-CPU Mac. The edge and
user service share one process with two Tokio I/O workers. The installed
native.6 services kept running separately. The candidate uses protocol
12 with the same per-request owner and socket checks. No prior TCP
table authorizes a later request.

#### Isolating the changes

- **Verification IPC.** With 600 unrelated connections open, the
  native.6 harness took 107 µs p95 to dispatch an existing connection
  check. The first candidate took 15 µs. In reverse order under
  heavier host contention, the candidate took 265 µs and native.6
  took 2,998 µs. The latter single-client runs still added 11.07 and
  12.05 ms respectively. Both comparisons preceded worker scheduling
  changes. Retaining a channel saved setup work but could not prevent
  the blocking workers from waiting for CPU.
- **Renewal.** One scan of four real jj workspaces with eight services
  took 7.71 ms p95 on native.6 and 1.75 ms after grouping checks. In
  reverse order it took 7.69 ms after grouping and 16.03 ms on native.6.
  Each trial checked 25 scans and the same eight publication handles.
  Checks use current kernel evidence. Services losing a listener must
  still re-establish readiness individually.
- **Scheduling.** The 40 ms application-delay workload ran four times
  with 12 CPU workers. Using normal scheduling, then User Initiated
  twice, then normal again gave added p95 of 21.40, 0.60, 1.60 and
  23.86 ms. A separate macOS fork and exec probe with a new session
  found that changing a parent thread's requested class from 21 to
  25 left its exec child's class at 21.
- **Allocation.** In alternating fresh and reused buffer probes with
  0, 600 and 1,024 unrelated loopback connections, median table copy
  times differed by at most 33 µs. The candidate retains only the
  existing allocation size hint.

#### Warm loopback traffic

The following two trials used 12 CPU workers. The first included the
24-route workload. The second selected only warm requests and held 600
extra loopback pairs throughout. All 4,800 measured pairs passed with
no new upstreams during measurement. Each number is in milliseconds.

| Extra pairs | Clients | App delay | Direct p95 | HTTPS p95 | Difference | Paired delta p95 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 1 | 0 | 0.45 | 1.64 | 1.19 | 1.13 |
| 0 | 8 | 0 | 2.17 | 3.05 | 0.88 | 1.63 |
| 0 | 8 | 40 | 50.82 | 52.79 | 1.96 | 5.71 |
| 600 | 1 | 0 | 0.55 | 4.81 | 4.26 | 4.55 |
| 600 | 8 | 0 | 1.38 | 5.32 | 3.94 | 4.61 |
| 600 | 8 | 40 | 48.21 | 51.80 | 3.59 | 8.34 |

All six differences of p95s met the proposed N7 limit. P95 of the
paired deltas exceeded 5 ms for the two delayed workloads. Across the
first run's 2,513 reused admissions including warmups, only 17 needed
a new check channel. With 600 extra pairs, listener p95 increased from
0.64 to 2.77 ms while blocking worker queue p95 stayed at 8 µs.

Under the same 12-worker CPU load the scaling test reached 8,623
requests/s across 24 services on eight simulated checkouts. Individual
route p95 ranged from 4.41 to 5.43 ms. All 400 HTTP/2 requests reused
an upstream. Their p95 was 1.06 ms and their maximum was 95.98 ms.
Withdrawal of one checkout closed three routes and preserved all 21
others. The separate real jj renewal test kept all eight service
bindings intact.

#### Rails importmaps and navigation

Two concurrent Rails 8.1.4.1 and Puma 8.2.0 fixtures ran with 12 CPU
workers. Each cell below gives the two origins' results in milliseconds.
Each origin had a separate direct and HTTPS connection for 50 warmups
and 1,000 matched health checks. The socket pressure stayed constant
during a trial. The rest of the host remained shared.

| Extra pairs | Direct p95 | HTTPS p95 | Difference | Paired delta p95 |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 6.94 / 6.87 | 7.44 / 7.42 | 0.50 / 0.54 | 1.45 / 1.52 |
| 600 | 3.60 / 3.57 | 5.27 / 5.25 | 1.67 / 1.68 | 3.01 / 3.03 |
| 1,024 | 2.56 / 2.76 | 6.08 / 6.34 | 3.52 / 3.58 | 4.38 / 4.43 |

All 6,000 pairs completed on the original connections. At 1,024 extra
pairs, p95 was 10 µs for dispatch, 9 µs for the worker queue and
3.68 ms for the listener. A larger or faster-changing table can still
take longer than 5 ms to obtain.

With four CPU workers, all 1,952 asset pairs in 50 batches had correct
status, contents and connection behavior. The 16-module warm serial
batches took 24.63 / 31.73 ms and 20.44 / 35.01 ms direct / HTTPS.
Four clients took 38.91 / 40.88 and 40.59 / 42.97 ms. Full TLS handshake
p95 was 1.05 and 1.09 ms in the 16-module cold serial batches. Headless
Chromium with 12 CPU workers reached ready over HTTP/2 in 40.7 ms for
16 modules and 152.1 ms for 64. The reload took 7.8 ms. Turbo visits in
both directions took 14.9–26.5 ms and retained the JavaScript context.

#### Same-host comparison against native.6

The two Rails apps ran together with all 12 CPU workers and 600 extra
loopback pairs held open across four trials. Native.6 ran first and
last, native.7 twice in between. The same driver ran for both test
binaries. A temporary Node launcher selected the paired workload in
place of the asset driver argument so the older harness could run it.
No app or installation settings changed between trials.

| Trial | Build | App A added p95 (ms) | App B added p95 (ms) | Dispatch p95 (µs) | Listener p95 (ms) |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | native.6 | 9.09 | 9.43 | 214 | 8.99 |
| 2 | native.7 | 1.77 | 1.92 | 9 | 2.39 |
| 3 | native.7 | 1.74 | 2.13 | 9 | 2.37 |
| 4 | native.6 | 6.53 | 6.99 | 213 | 7.22 |

The comparison adds 8,000 matched pairs. The two app columns show
HTTPS p95 minus direct p95 for 1,000 pairs on each origin. The last two
columns combine both apps and warmups. P95 of individual paired deltas
was 8.17–10.63 ms on native.6 and 3.08–3.31 ms on native.7.
Load from other applications varied. The figures establish a local
improvement on this workload and cannot predict every host's latency.

**Verification scope.** B5, B6, N5, N6 and N7 have partial evidence.
On this Mac, `scripts/check` passed serially including formatting, Clippy
and 351 library tests. One Python case was skipped. Both
`scripts/check-native` and `scripts/check-native-listener` passed,
including 14 regular listener cases and the newly bound IPv6 listener
transition. The local and paired dashboard fixture passed in headless
Chromium. An offline Linux arm64 container passed 16 focused unit tests
and 12 regular listener cases. Three isolated cases were ignored there.
The first Mac run of the new IPC test closed its fixture peer too early
to read credentials. Keeping both ends open for the identity lookup
fixed that test. The complete suite passed on the corrected fixture.

The local native.7 Mach-O build passed the ad hoc signature and checksum
checks. The fixture trials above left native.6 running.

#### Installed native.7 follow-up · 23 December 2026

After the approved local upgrade, the CLI, edge, issuer and user service
reported native.7 and protocol 12. The trust fingerprint was unchanged.
The existing project returned HTTP 200 over verified HTTP/2 after restart.
A separate disposable Rails checkout ran alongside it. These installed
trials used ambient load on the same 12-CPU Mac with no synthetic CPU
workers. Each row uses 50 warmups and 1,000 matched health checks on
persistent connections.

| 1 min load | Direct p95 (ms) | HTTPS p95 (ms) | Difference (ms) | Paired delta p95 (ms) | HTTPS peak (ms) | Matching direct (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 30.90 | 101.553 | 105.633 | 4.079 | 9.177 | 327.626 | 326.484 |
| 16.70 | 14.849 | 17.710 | 2.861 | 4.509 | 122.533 | 121.023 |
| 20.61 | 18.808 | 20.301 | 1.493 | 5.224 | 95.948 | 84.483 |

All three differences between p95s passed the 5 ms budget. Two of three
p95s of individual paired differences exceeded 5 ms. After the first trial
the dashboard reported 128 of 128 responses on reused connections, 122 µs dispatch
p95, 3.8 ms connect and verify p95 and 80.4 ms app wait p95. Each stage
has its own percentile.

Two asset runs at one-minute loads of 36.79 and 22.55 each passed all
25 batches with 976 HTTP 200 responses per path. Warm sequential batches
of 16 modules took 153.60/213.98 and 65.29/98.83 ms (direct/HTTPS).
With four clients they took 256.48/256.06 and 72.31/76.13 ms. Cold TLS
handshake p95 reached 288.16 ms for 16 modules at eight clients in the
first run and 10.15 ms for the same case in the second.

The installed Chromium check passed. HTTP/2 readiness took 132.6 ms
for 16 modules, 297.2 ms for 64, 30.2 ms for the 16-module reload and
16.2–35.0 ms for Turbo visits. Reload and Turbo visits fetched no new
modules. The disposable checkout was stopped and removed after testing.

This adds partial N6 and N7 evidence. Multi-user isolation, the full
Linux x86-64 and macOS release gates and N7 transfer memory limits
remain unverified for this build.
