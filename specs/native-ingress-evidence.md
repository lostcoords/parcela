# Native release evidence

The [acceptance contract](native-ingress-contract.md) defines B1–B12 and N1–N12. A reference result records current behavior, including failures. Only a successful test against the replacement counts towards its gate. No deployment, system trust or network enrollment is part of these checks.

## A · Linux reference on 19 December 2026

Tower ran Arch Linux x86-64, kernel 7.2.11-arch1-1, AMD Ryzen 7 5800X with 16 logical CPUs and 31 GiB RAM. The test used Rust 1.95.0, Node 26.8.2, Chromium 155.0.8059.84, Caddy 2.11.9 and a checksum-verified published v0.14.0 Linux x86-64 archive. The reference executable is from the release archive. The Rust counts use a debug build of local main at `9d7203aa`.

| Command | Executed and observed |
| --- | --- |
| `scripts/check` | Formatting and Clippy passed. Rust passed 465 tests, with four opt-in GitHub or offline guest tests ignored. Python passed 31 tests, with two zsh examples skipped. |
| `scripts/check-reference PATH_TO_PUBLISHED_PARCELA` | The quiet and status windows kept sending frames. All three preview starts and all three stops closed the primary WebSocket. Each of the eight HTTPS probes returned 200. Both checkouts used real supervisors. |
| `scripts/check-live --no-build --binary ABSOLUTE_PATH_TO_PUBLISHED_PARCELA --jobs 2 core dashboard service-sets ports docs-example recovery` | Core 24 checks, service sets 13, named ports 4, docs example 10, recovery 42. The dashboard passed 12 groups, including a group with 40 Chromium checks. Set `PARCELA_PLAYWRIGHT_MODULE` and `PARCELA_CHROMIUM_EXECUTABLE` for browser coverage. The first dashboard attempt lacked the bundled browser. The rerun used the system Chromium in a disposable profile. |
| `scripts/check-native` | The isolated listener passed 13 Rust tests and 100 route cycles with 302 acknowledged WebSocket pings and SSE events. The original HTTP/2 connection survived withdrawal. Streaming uploads and pending headers returned 503 and released their upstream sockets. |

The live comparison excludes Compose, upgrade downloads and external sharing. A pinned CI job reproduces the failure on the published archive. The native job runs without a Caddy dependency. The fixed-name backend fixture measures protocol behavior. It cannot prove machine identity, setup ordering, service recovery, cold boot or physical devices.

## B · Vite hot updates on Linux

Run `npm ci --ignore-scripts` in `tests/fixtures/hmr`. On Linux with NSS certutil and a Playwright Chromium build or `PARCELA_CHROMIUM_EXECUTABLE`, run `node tests/fixtures/hmr/check.mjs target/debug/examples/native-ingress` from the repository root. The fixture imports its temporary CA into an empty browser home. It never changes host trust.

Chromium 155.0.8059.84 and Brave (Chromium 156.0.8078.48) each kept the original document and WebSocket across 100 publications and withdrawals of the second route. Each applied 12 Vite 8.4.4 edits. The first run missed the last of two rapid writes, so the fixture spaces edits by at least 100 ms and counts watcher events when a timeout occurs. This is a real browser and HMR server with fixture publication. It covers part of N2. It does not exercise two supervised checkouts.

## B · HTTP, revocation and quotas on Linux

`scripts/check-native` exercises the debug listener with a Caddy invocation trap. The test passed the 100-cycle check, 27 HTTP cases and targeted browser-grant revocation. It retained the second grant and the original HTTP/2 session while the first lost its WebSocket, stalled HTTP/1.1 download, pending response, zero-window HTTP/2 stream and upload. The test checks cancellation at the backend as well as at the client. HTTP/1.1 grants remain charged until the transport flushes or closes. The h2 driver resets revoked streams even when the peer has stopped reading.

The test covers unchanged HTML, headers and cookies, ambiguous framing, header-only status codes, redirects, unbounded-length request bodies, informational responses, selected trailers and slow uploads. Early Hints forwards bounded Link fields. No HTML injection or application-origin management is enabled. These are partial N2 and N5 results. The backend and grant issuers in this test are fixtures.

Run `PARCELA_TEST_BUDGETS=1 node scripts/check-native.mjs target/debug/examples/native-ingress` for the Linux N6 and N7 probes. The first N6 experiment compared back-to-back control requests with paced traffic during a build. It missed the limit with p99 of 0.80 and 22.28 ms respectively. The corrected test uses 600 requests at 10/s for **both** samples. It holds a stream for B while A holds 32 streams and receives 61 quota denials. This isolates the two proxy accounts. It still needs repetition with actual agents, concurrent publication and slow probes.
