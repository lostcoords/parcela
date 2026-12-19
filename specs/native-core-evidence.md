# N1 · Native core on Linux x86-64

[Installation contract](native-ingress-contract.md#what-one-installation-includes) · [Disposable guest guide](native-installation.md)

## Reproduce

Use an ordinary account on an Arch Linux x86-64 builder with KVM, QEMU, the running kernel and its TCP diagnostics and dummy network modules, the Arch keyring, Cargo, rustc, binutils, bsdtar, cpio and zstd. Build a previous, compatible native candidate in its own checkout. The installer must retire incompatible earlier agents. The first recorded upgrade used two builds with IPC version 2.

```sh
# In the earlier checkout
PARCELA_BUILD_REVISION=20261219.e4436800 cargo build --locked --release --features native --bin parcela

# In the candidate checkout
scripts/check-native-core-vm /absolute/path/to/earlier/target/release/parcela \
  /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/python-3.14.8-1-x86_64.pkg.tar.zst \
  /path/to/openssl-3.6.5-1-x86_64.pkg.tar.zst
```

To use a trusted, locally built archive, pass `--archive /path/to/current.tar.gz` before the previous executable. Keep the adjacent `.sha256` file. The [packager](../scripts/package-native) checks the host, core features, format, provenance and member digests before extraction. A mismatch aborts the test. Neither the archive nor a checksum in the same directory authenticates the publisher. For an earlier archive, first run `scripts/package-native --verify /path/to/previous.tar.gz --extract-to /new/private/directory` and supply the extracted `parcela` as the previous executable.

The driver verifies all three Arch inputs against adjacent detached signatures. Without `--archive` it builds the current candidate with the same flags. In either mode it compiles the [tiny HTTP fixture](../scripts/live/native-macos-app.rs) with rustc. Supply only a trusted previous build. Both candidates run as administrator inside a disposable guest. No host installation, accounts, trust changes, persistent disk, shared folders or network adapter are involved.

## What the guest measures

The machine uses systemd socket activation on exactly `127.0.0.1:32443` and `[::1]:32443`. Project backends can use ports 38300–38331. Provisioning checks a running systemd, `systemctl`, `systemd-sysusers` and `groupdel`. Project scripts use `/bin/sh`. The Linux agent needs process and socket information from procfs and TCP diagnostics. These are OS requirements.

The [guest](../scripts/live/native-core.sh) removes the package manager, OpenSSL executable, Python entry points, curl, ps and ss from the system directories. It checks for Caddy, other common proxies, Node, Ruby, lsof, VCS tools, version managers, Docker and Tailscale before installation. This covers the clean PATH used by the agent as well as the login PATH. A private [observer](../scripts/live/native-core.py) under `/root` uses Python and the OpenSSL libraries to drive commands, authenticate to the dashboard and verify TLS against the exported CA and each URL's DNS name. Only the root observer can run the relocated Python interpreter and ss listener probe. The compiled fixture only serves the developer UID and process ID on IPv4 loopback.

QEMU starts with `-nic none`. Inside the guest an isolated Linux dummy interface receives both default routes and the configured DNS resolver's traffic. The observer requires the transmit count to increase on separate IPv4 TCP, IPv6 TCP and DNS probes. It then measures the entire lifecycle with update and telemetry opt-outs unset. This detects emitted packets even when the caller ignores a failed connection. It cannot count calls rejected before transmission, traffic on loopback or activity after the test window.

## Linux observations on 19 December 2026

All seven guest checks passed. An AMD Ryzen 7 5800X host with 32 GiB RAM ran QEMU 11.1.4 with KVM, four host-model vCPUs and 3 GiB guest RAM. The guest used Arch Linux x86-64, kernel 7.2.11-arch1-1 and systemd 262.2-1. The release profile and fixture used rustc 1.95.0. The observer used Python 3.14.8 and OpenSSL 3.6.5. The candidate's ELF dependencies were `libgcc_s.so.1`, `libm.so.6`, `libc.so.6` and `ld-linux-x86-64.so.2`.

At `ded1f71e` two fresh boots reproduced a failed first launch immediately after restarting both services. Although `doctor` could reach the new edge, the agent tried to send the next request on its previous Unix socket and got a broken pipe. Waiting one second in a diagnostic run allowed the agent's heartbeat to detect the disconnect. The [agent](../src/machine/account/link.rs) now checks an idle channel before creating a request. It never retries a command after sending it. The recorded check launches immediately after confirming the new edge is reachable.

| Native Rust sources | Release executable SHA-256 |
| --- | --- |
| Previous `e4436800` | `573b44272188d5a60ea94fec55bb9d1b9394870811948b4138d29a19004b33be` |
| Candidate `f75bd1c4` | `3091be2f7716da6cdbf081d6bafce4a8eca41f7f2af4545f81851514b913567e` |

- Fresh provisioning refused developer-owned copies at `/usr/bin/parcela` and `/usr/local/bin/parcela`. The staged installer preserved those files. A developer copy of the installed binary could not run `doctor`. Reapplying the protected policy kept the executable, configuration, journal, CA, service definitions and service PIDs unchanged.
- The edge and issuer ran the managed binary under distinct service accounts. The account agent, supervisor and HTTP fixture ran as Alice. Alice owned the files in her home and active account state. The fixture used no VCS. Previewing and writing `init`, setup, `up`, `logs`, `status`, `doctor`, dual-stack HTTPS, dashboard login, dashboard assets and generation-checked `down` all worked. Status and stop by ID still worked after moving the checkout.
- Stopping released the backend port and returned 503 for the saved URL. Restarting issuer, edge and app kept the URL without rerunning setup. Uninstall released both HTTPS sockets. Reinstall provisioned a fresh CA. Upgrading the previous build replaced the agent and retained the stopped project's workspace ID, CA and URL on the next launch.
- Both setups wrote markers in their own data directories. Uninstall preserved both in protected retirement storage. Alice could no longer read those paths. A launch against the previous enrollment's project returned `retained_data` before setup. The upgrade test used a distinct project ID.
- Four calibration packets reached the dummy device. The transmit counter stayed at four through both removals. The Arch TLS bundle was byte-identical and no Parcela system anchor appeared. The terminal trust guard was enabled throughout.

**N1 remains open.** This run covers two locally built Linux x86-64 release-profile candidates on one distribution. Signed distribution packages, migration from the released Caddy installation, explicit system trust changes, a cold host reboot, graphical browsers, Linux arm64 and macOS require separate evidence.

## Archive checks at `44688a595079`

These local, unsigned [packages](native-package.md) identify the source
used for the tests on 19 December 2026 UTC. Their digests are build records.
They have no distribution signature.

| Target and options | Bytes | Rust source links | Archive SHA-256 |
| --- | ---: | ---: | --- |
| Linux x86-64 core | 7,420,580 | 136 | `9f3f8e43b0cc1f8b248f0a162d599c21106c2afbac8f77c2c1bf0d20fe6e8794` |
| Linux x86-64 LAN and embedded tailnet | 18,196,255 | 242 | `0ef8426e576dfdf424315605dc5134e1366bd75443f67521c1498eed70ad553c` |
| macOS arm64 core | 6,621,080 | 133 | `3bbbf490765c4316a595dd8078cbe1f6af7a3f3391344785afb003efc25e4171` |

The core Linux package passed all seven groups above, including
reinstallation and upgrade from the previous local build. The app and
account agent ran unprivileged. Both loopbacks served verified TLS. No
new packet reached the dummy interface after calibration. This used the
archive payload through `scripts/check-native-core-vm --archive`. The
combined package passed build and archive verification. A separate
installed test with the real SDK linked passed 38 groups on Linux.
It used no live tailnet enrollment.

On macOS arm64, the exported source matched all 769 tracked files and
executable bits of the local jj snapshot. The build used Rust 1.95.0 and
cargo-about 0.9.2. Archive verification and extraction succeeded. The
extracted executable returned the expected `0.14.0-native.1` version and
help. The ordinary checks, native forwarding fixture, read-only trust and
listener checks, and three opt-in Darwin tests also passed. No account,
system keychain, launch daemon, privileged listener or login item was
changed. This cannot verify the macOS installation or trust lifecycle.
N1, D and F remain open.

## Archive checks at `161dae782944`

The next local, unsigned candidates use IPC 8 and catalog 4. Each
archive passed `scripts/package-native --verify` with its exact feature
set. The tests below used the extracted executables. No release was
published or installed on a working computer.

| Target and options | Bytes | Rust source links | Archive SHA-256 |
| --- | ---: | ---: | --- |
| Linux x86-64 core | 7,670,798 | 136 | `e527f1d7246d8f2d5993865d1991f387e41ffebc02b0b14875de9f062d1f60b7` |
| Linux x86-64 LAN and embedded tailnet | 18,641,737 | 244 | `787d396334366c8a80cf535d6169d868a2e02e15068b2b6d14c8eb2a6d6b726d` |
| macOS arm64 core | 6,904,076 | 133 | `54912478755c854ff77d03950932824ff4a1f949574d1c8e24186aec344fd6c0` |

- The Linux core passed all seven groups. Reinstall preserved data.
  Upgrade from the earlier catalog 4 build retained the root CA and the
  checkout origin. Only the four calibration packets reached the dummy
  interface. The system trust bundle stayed unchanged.
- The same core archive passed the [Git worktree test](native-rails-evidence.md#one-login-and-two-git-worktrees)
  and the [20-group rehearsal](native-cutover.md#gate-f-browser-decisions)
  with a real v0.14 release, including both dashboard retention decisions.
- The combined archive passed 42 installed groups with two busy developer
  accounts, an initially idle third account, Git and jj. The same archive
  passed the [device preflight](native-private-access.md#optional-mac-client-and-disposable-device)
  through two boots with headless Brave on the Mac. It received no enrollment
  key. No device, public hostname or private route was created.
- On macOS arm64, SHA-256 and executable bits matched 897 tracked files
  with no additional build inputs. Extraction, help, the version check
  and unprivileged checks passed. The listener and trust tests made no
  changes to login items, system trust, users or host services.

The table omits Linux arm64 and macOS x86-64. Their native builds have
not been verified. N1 still requires clean macOS hosts, system trust and
the remaining target installations.
