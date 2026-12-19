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

## Limits

These results cover selected [N4 and N11](native-ingress-contract.md#verification-and-operating-budgets) cases. They do not prove every low-level write, sudden loss of physical power, suspend, macOS installation, cleanup of a v0.14 machine or release packaging. The artifact change in this fixture uses a marker appended to the same executable. The [clean core fixture](native-core-evidence.md) separately upgrades an actual earlier native build. Neither test authorizes a cutover.
