# Installed Linux ingress budgets

[N6 and N7](native-ingress-contract.md#verification-and-operating-budgets) exercise the installed native candidate on loopback. Run the following as a non-root user on an Arch Linux KVM host. Supply the Arch bootstrap and packages with adjacent `.sig` files from the same release set.

```sh
scripts/check-native-budget-vm "$VM"/archlinux-bootstrap-x86_64.tar.zst \
  "$VM"/python-*.pkg.tar.zst "$VM"/sudo-*.pkg.tar.zst \
  /var/cache/pacman/pkg/openssl-3.6.5-1-x86_64.pkg.tar.zst
```

The guest kernel needs fanotify permission events for the blocked file check. To test an existing core archive, put `--archive "$CORE_ARCHIVE"` before the bootstrap path. By default the harness verifies the signatures and builds `cargo build --locked --features native --bin parcela --release`. It boots a RAM-only systemd guest with no network adapter, shared disk or host ports. All installation, account creation and removal happen inside the guest. The client verifies the exact leaf name with the guest's exported CA. No system trust is added. The installed listener pair uses port 32443 and the backend range is 28000–28100.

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
