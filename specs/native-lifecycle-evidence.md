# Native installation recovery on Linux

On 19 December 2026 the release build with the `d51e8124` removal sequence passed 22 groups in four KVM boots using the [lifecycle fixture](../scripts/check-native-lifecycle-vm). The guest used Arch Linux x86-64, systemd 262.2, Linux 7.2.11, four virtual CPUs, 3 GiB RAM and a temporary 128 MiB ext4 volume. The host used QEMU 11.1.4, an AMD Ryzen 7 5800X and rustc 1.95.0. No network adapter, desktop, shared host directory or host service was involved. An independent Caddy instance answered at `127.0.0.2:32443` during each boot.

## Reproduce

Use the [Linux guest prerequisites](native-installation.md#reproduce-the-linux-check) with Caddy available on the builder for the coexistence check. The driver copies it to a separate guest directory outside Parcela's executable search path. It creates a private disk image and discards it on exit. No root access is required on the builder.

```sh
scripts/check-native-lifecycle-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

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

The third and fourth boots interrupted disablement and removal before systemd's temporary-directory configuration changed. An earlier build failed this case because the new directories in `/run` no longer matched the recorded inodes. The installer now checks the kernel boot ID and validates recreated directories against the old managed tmpfiles definition. It preserves group reservations in the same journal update. Only a verified boot transition can reset volatile identities. The fixture also refused a reassigned group, an occupied archive, a substituted persistent tree and same-device bind mounts before further mutations.

## N4 · Suspend and resume

Run the [S3 check](../scripts/check-native-suspend-vm) with the same signed Arch inputs on a KVM host with QEMU's PC machine and ACPI S3 support. Cache the locked Cargo dependencies first. The build runs offline.

```sh
scripts/check-native-suspend-vm "$BOOTSTRAP" "$PYTHON" "$OPENSSL" "$SUDO"
```

The [guest](../scripts/live/native-suspend.py) checks its kernel marker, DMI product name, root service identity and loopback-only interfaces before requesting deep sleep. The host wakes only its QEMU child through a private pipe. Each cycle requires both QEMU power events and more than six seconds of guest suspend time measured by subtracting active time from elapsed boot time. A missing S3 transition fails the test.

The installed release uses exact loopback HTTPS on port 32443. Before each sleep, the client verifies the leaf against the guest CA and opens an HTTP/1.1 keep-alive connection, an event stream and a WebSocket. The backend confirms receipt of the first byte of a two-byte upload. The guest stops the account agent in one cycle and the run supervisor in the other.

On wake the client concurrently sends the final upload byte and a masked WebSocket frame, reads the event stream and requests the app on the old connection and a new IPv6 connection. Both requests must return 503 on the first attempt. The [app](../scripts/live/native-suspend-app.py) attempts a second event and WebSocket message only after its boot clock has advanced by five seconds. The test bounds active time to less than four seconds to rule out pre-sleep buffering and ordinary timeout expiry.

On the Linux release build at `734ae0e7`, both first requests returned 503 in each cycle. The interrupted upload also returned 503. Despite these responses, the app received both the final upload byte and the masked WebSocket frame after wake. With the supervisor stalled, the client also received both expired messages. This reproduced the gap between a socket becoming ready and the next lease timer after wake.

On 20 December 2026 the release build at `9033da75` passed both cycles in a single diskless Arch guest. The run used Linux 7.2.11, systemd 262.2, QEMU 11.1.4, four virtual CPUs and 3 GiB of RAM.

| Stopped process | Measured S3 time | Time from wake to completion of all five client probes | First HTTP requests | Expired bytes delivered |
| --- | ---: | ---: | --- | --- |
| Account agent | 8.679 s | 0.360 s | Both 503 | None |
| Run supervisor | 8.011 s | 0.045 s | Both 503 | None |

Both streams closed and the incomplete upload ended while the selected process remained stopped. After it continued, the test checked the backend for late delivery of the masked frame and final upload byte. HTTPS recovered with the same URL, workspace, run and app PID. The edge, agent and supervisor kept their original PIDs. A run-checked stop then withdrew the app.

## Limits

These results cover selected [N4 and N11](native-ingress-contract.md#verification-and-operating-budgets) cases. They do not prove every low-level write, sudden loss of physical power, physical-machine suspend, macOS installation, cleanup of a v0.14 machine or release packaging. The artifact change in the four-boot fixture uses a marker appended to the same executable. The [clean core fixture](native-core-evidence.md) separately upgrades an actual earlier native build. These tests do not authorize a cutover.
