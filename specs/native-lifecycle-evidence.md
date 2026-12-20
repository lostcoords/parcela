# Native installation recovery on Linux

On 19 December 2026 the release build with the `d51e8124` removal sequence passed 22 groups in four KVM boots using the [lifecycle fixture](../scripts/check-native-lifecycle-vm). The guest used Arch Linux x86-64, systemd 262.2, Linux 7.2.11, four virtual CPUs, 3 GiB RAM and a temporary 128 MiB ext4 volume. The host used QEMU 11.1.4, an AMD Ryzen 7 5800X and rustc 1.95.0. No network adapter, desktop, shared host directory or host service was involved. An independent Caddy instance answered at `127.0.0.2:32443` during each boot.

## Reproduce

Use the [Linux guest prerequisites](native-installation.md#reproduce-the-linux-check) with Caddy available on the builder for the coexistence check. The driver copies it to a separate guest directory outside Parcela's executable search path. It creates a private disk image and discards it on exit. No root access is required on the builder.

```sh
scripts/check-native-lifecycle-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

The default test uses two images of the local release build. It appends a
marker to the first image so the installer detects an executable change.
For recovery across builds, supply a [verified core archive](native-package.md)
and a distinct previous native executable. Both run as administrator inside
the guest. Use trusted Linux x86-64 artifacts and keep each archive's
`.sha256` file beside it.

```sh
scripts/package-native --verify "$previous_archive" --extract-to target/previous-native
scripts/check-native-lifecycle-vm --archive "$core" target/previous-native/parcela \
  "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

The earlier build must support the same installation journal and report
`pending_stage` and `retirements` in its plans. The guest exercises interrupted
provisioning on that build before starting the upgrade. The runner prints
the archive digest and both executable digests. The guest checks each installed
binary against the staged file and installation receipt, then checks the new
image again after reboot. Keep the digests with the results. The separate
`--headless` suite builds its own candidate.

During the port change the test interrupts both the handover and the rollback.
It leaves the old sockets open with the edge stopped, checks that an unexpected
systemd override prevents recovery, then verifies that retrying restores the
previous edge without an incoming HTTPS request.

## Observations

The [guest](../scripts/live/native-lifecycle.py) observes its own installer child. At each named checkpoint it terminates that child when it observes a change during a successful sync or completion of an OS helper. It calls the matching plan again, checks that the plan preserves the observed files, and resumes with the same request. The test inspects each directory move in the plan and compares its state with the actual source and destination.

| Operation | Checkpoints | Outcome |
| --- | ---: | --- |
| Provision two accounts | 38 | Stale jobs, a shadow executable and occupied listeners stopped the initial plan. Repeated installation converged on one service pair. |
| Change executable and HTTPS port | 12 | A late port conflict rolled back to the earlier executable, policy and exact loopback port 443. A subsequent change to 32443 succeeded. |
| Rotate intermediate | 6 | The signer rotated once. The edge stayed up. |
| Disable and re-enroll | 30 | The new enrollment received a fresh ID, proof and group. The original data remained behind the retired gate. |
| Uninstall | 31 | Both HTTPS sockets were released, account trees preserved and an independent server left intact. The next install generated a new machine ID and CA. |

Uninstall publishes the withdrawal marker before the pending journal update. A retry recognizes a matching marker even if the installer stopped before saving the journal. The [device tests](native-private-access.md) also check withdrawal on an edge that is still running.

The second boot recovered a spilled SQLite transaction from a killed writer, started HTTPS without a login, and left both user agents and projects stopped. Old browser sessions failed after the users reconnected. User starts retained workspace IDs, HTTPS URLs and completed setup state.

The expanded fixture passed 24 groups over the four boots (9, 7, 4 and 4).
It staged an uncertain final hook and verified the same boot could not
release the registration. On the next boot the owner could complete
retirement. The hook never ran a second time and its result remained
unconfirmed. This exercises the persisted recovery state. It does not
sample every possible interruption during a hook.

The third and fourth boots interrupted disablement and removal before systemd's temporary-directory configuration changed. An earlier build failed this case because the new directories in `/run` no longer matched the recorded inodes. The installer now checks the kernel boot ID and validates recreated directories against the old managed tmpfiles definition. It preserves group reservations in the same journal update. Only a verified boot transition can reset volatile identities. The fixture also refused a reassigned group, an occupied archive, a substituted persistent tree and same-device bind mounts before further mutations.

## Stopped names after a port change

The four-boot guest passed all 25 groups at `c05380d000c7` with the
`7ddfc806c686` regression. At `9a6e8c70`, replacing port 32443 with 443
left the old port in the CLI after the edge had moved the stopped page.
The updated test changes from 32443 to 443 and back with a stopped app.

On each change the owner's CLI, authenticated dashboard response, name
inventory and retirement review agreed on the reserved host. Port 443
had no port suffix. HTTPS returned 503 over IPv4 and IPv6. The saved
launch stayed byte-identical. A fresh launch then served the same URL
under a new run ID. The guest exercised the dashboard API. The separate
browser checks cover rendering and link selection.

## N4 · Suspend and resume

Run the [S3 check](../scripts/check-native-suspend-vm) with the same signed Arch inputs on a KVM host with QEMU's PC machine and ACPI S3 support. Cache the locked Cargo dependencies first. The build runs offline.

```sh
scripts/check-native-suspend-vm "$BOOTSTRAP" "$PYTHON" "$OPENSSL" "$SUDO"
```

The [guest](../scripts/live/native-suspend.py) checks its kernel marker, DMI product name, root service identity and loopback-only interfaces before requesting deep sleep. The host wakes only its QEMU child through a private pipe. Each cycle requires both QEMU power events and more than six seconds of guest suspend time measured by subtracting active time from elapsed boot time. A missing S3 transition fails the test.

The installed release uses exact loopback HTTPS on port 32443. Before each sleep, the client verifies the leaf against the guest CA and opens an HTTP/1.1 keep-alive connection, HTTP/1.1 and HTTP/2 event streams and a WebSocket. The backend confirms receipt of the first byte of a two-byte upload. The guest stops the account agent in one cycle and the run supervisor in the other.

On wake seven parallel probes send the final upload byte and a masked WebSocket frame, read both event streams and request the app over the old connection, a new IPv6 connection and a fresh HTTP/2 connection. Each GET and a final request while the process remains stopped must return 503. The backend marks any request for these paths. A separate positive control proves the marker works. The [app](../scripts/live/native-suspend-app.py) attempts a second event and WebSocket message only after its boot clock has advanced by five seconds. The test bounds active time to less than four seconds to rule out pre-sleep buffering and ordinary timeout expiry.

On the Linux release build at `734ae0e7`, both first requests returned 503 in each cycle. The interrupted upload also returned 503. Despite these responses, the app received both the final upload byte and the masked WebSocket frame after wake. With the supervisor stalled, the client also received both expired messages. This reproduced the gap between a socket becoming ready and the next lease timer after wake.

The initial wake fix at `9033da75` passed the HTTP/1.1 checks. On 19 December 2026 UTC the release build at `e319ff2e` passed both extended cycles in a single diskless Arch guest. The run used Linux 7.2.11, systemd 262.2, QEMU 11.1.4, four virtual CPUs and 3 GiB of RAM.

| Stopped process | Measured S3 time | Time from wake to completion of all seven probes | All four GETs | Expired bytes delivered |
| --- | ---: | ---: | --- | --- |
| Account agent | 8.120 s | 0.360 s | 503 | None |
| Run supervisor | 8.011 s | 0.045 s | 503 | None |

The existing HTTP/2 stream returned `CANCEL`. Both other streams closed and the incomplete upload ended while the selected process remained stopped. After it continued, no GET marker, partial WebSocket frame or final upload byte arrived at the backend. HTTPS recovered with the same URL, workspace, run and app PID. The edge, agent and supervisor kept their original PIDs. A run-checked stop then withdrew the app.

Separate in-memory regression tests pause pending HTTP/1 writes, flushes, upgrades and shutdown. Another test expires one stream while HTTP/2 headers or DATA remain queued and verifies that a sibling still completes. Check informational replies before submission. Cancellation can discard queued HTTP/2 frames before the codec takes them. It cannot recall bytes already committed to the codec or the transport.

## Limits

These results cover selected [N4 and N11](native-ingress-contract.md#verification-and-operating-budgets) cases. They do not prove every low-level write, sudden loss of physical power, physical-machine suspend, macOS installation, cleanup of a v0.14 machine or release packaging. The artifact change in the four-boot fixture uses a marker appended to the same executable. The [clean core fixture](native-core-evidence.md) separately upgrades an actual earlier native build. These tests do not authorize a cutover.

## Installed suspend rerun on 19 December 2026 UTC

One early owner-stall run closed a reused HTTP/1.1 connection before
the expected 503. The client reported a broken pipe. The assertion
remains strict. With added timing diagnostics at `d1ca4eb8`, 24 fresh
Linux KVM boots passed 48 S3 cycles. Each boot paused the agent once
and the supervisor once. Both HTTP versions returned 503 without a new
application request. SSE, WSS and upload connections closed without
forwarding expired bytes. The same run and application recovered.

The original failure is unexplained. This series exercises virtual S3
and does not establish physical laptop behavior.
