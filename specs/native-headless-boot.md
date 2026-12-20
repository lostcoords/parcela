# N12 · Linux user services at boot

The Linux candidate can keep the user service for each selected login available without an interactive login. Boot activation gives the account its existing private IPC and loopback dashboard. It adds no network listener, tailnet device, browser approval or sharing permission. Each workspace stays stopped after a reboot. Opening an app URL cannot start the user service or the app.

**Gate E remains closed pending verification.** This check covers the [N12 cold-boot requirement](native-ingress-contract.md). Remote device identity, pairing from a trusted terminal, browser profile persistence, revocation, certificate renewal and direct access from Brave on a Mac require separate evidence.

## Operator opt-in

Use a disposable Linux host with systemd and unified cgroup v2. Build the isolated candidate with `cargo build --locked --release --features native-headless --bin parcela`. Follow [native installation](native-installation.md#inside-a-clean-systemd-guest) to stage the verified binary in a root-protected path. The Linux `native-tailnet` build includes this support. Builds without `native-headless` and other platforms reject `headless: true`.

For example, prepare a root-owned request at `/etc/parcela-request.yaml` for two existing local logins.

```yaml
schema: 1
accounts:
  - login: alice
    headless: true
  - login: bob
    headless: false
```

Review and apply it as administrator.

```sh
/opt/parcela/staging/parcela install --policy /etc/parcela-request.yaml --plan
/opt/parcela/staging/parcela install --policy /etc/parcela-request.yaml
```

Read `boot_changes` in the preview before applying the policy. An
action of `remove` means the installer will stop the existing user
service and remove its `unit` and `link`. A `restart` replaces a running
service, for example during a binary upgrade. Unchanged services and new
enrollments have no entry here. Check the proposed accounts for newly
enabled services. A [blocked plan](native-installation.md) still shows
this preview and names the owners who need to stop their runs.

A fresh enrollment defaults to on-demand startup. Omitting the setting preserves an existing choice. Explicit `false` retains the enrollment and returns it to on-demand startup. Stop that account's active runs before changing its startup mode. Disabling the account removes boot activation. Re-enrollment creates a new identity and defaults to on-demand startup again.

## Service ownership and recovery

The installer creates one `parcela-agent-<uid>.service` per selected login and enables it under `multi-user.target`. The unit runs the installed executable directly as the enrolled UID, with no terminal or login shell. The user service checks its enrollment ID, login, effective identity, protected proof, installed executable and system service cgroup. The CLI waits for the managed service if it is down. Unselected accounts retain normal CLI startup.

The user service sends [systemd readiness](https://man7.org/linux/man-pages/man5/systemd.service.5.html) only after the edge confirms a published dashboard route. An earlier pulse can arrive while the issuer is still preparing the certificate. A restart requires a fresh dashboard sign-in. The [service kill policy](https://man7.org/linux/man-pages/man5/systemd.kill.5.html) targets only the user service because the run supervisor owns its children. A user service crash can leave those processes running. Administrative changes that replace or retire the user service first fence new starts and require the affected runs to be idle.

Use `parcela doctor --json` as the enrolled user. Check `headless`, `agent`, `agent_connected` and `reason`. A stopped boot service reports `boot_agent_unavailable`. An inaccessible home can produce `home_unavailable` even while the user service is healthy. This diagnostic checks directory access and cannot determine whether an encrypted volume is mounted. It never unlocks a home. The dashboard includes the same warning.

Inspect the named service with `systemctl status` as administrator. Reconcile a stopped service with the normal installer. Resume an interrupted operation using the same staged artifact. Inspect a conflicting unit, override or enablement link before retrying. The installer refuses to overwrite or remove an unrecognized job.

## Reproduce in isolation

Use the [Linux guest prerequisites](native-installation.md#reproduce-the-linux-check) and the signed Arch inputs with adjacent signatures. Run as an ordinary builder user.

```sh
scripts/check-native-lifecycle-vm --headless "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

To test an upgrade, supply a verified `native-lan,native-tailnet` archive and the previous installation's executable. This mode uses both binaries unchanged.

```sh
scripts/check-native-lifecycle-vm --archive "$ARCHIVE" --headless "$PREVIOUS_NATIVE_BINARY" \
  "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL"
```

On 20 December 2026 all 16 checks passed with Tower's installed core executable and the Linux archive built from `f56594e1fc41`. The upgrade preserved the local CA, dashboard and app origins, and one-time setup. It invalidated old sessions. The enrollment plan still required a new device. No tailnet key entered the guest.

On 19 December 2026 the optimized Linux x86-64 candidate passed all 15 checks. The builder used rustc 1.95.0 and QEMU 11.1.4. The guest used the signed Arch bootstrap and Linux 7.2.11. The first run exposed a 503 from the account dashboard immediately after the service became active. Waiting for the published route fixed the failure and the same HTTPS assertion passed on the next two cold boots.

The [fixture](../scripts/live/native-headless.py) carries a disposable 128 MiB ext4 disk through four separate KVM boots. Each boot has four virtual CPUs, 3 GiB RAM, no network adapter and a fresh runtime directory. Only the guest installs accounts, writes service definitions and runs systemd. The HTTPS client verifies the guest CA directly and changes no trust store.

| Boot | Required evidence |
| --- | --- |
| Install | Reject a foreign fragment, unowned link and inherited override. Transfer an on-demand login to systemd and refuse manual takeover or cross-account IPC. Keep the run supervisor and application processes alive if the user service crashes. |
| Reboot | Before any developer CLI call, observe only the selected login's user service. Verify the previous session and both live runs are gone. Check unavailable-home diagnostics, explicit start, stopped-service repair, artifact replacement and return to on-demand startup. Interrupt disable after removing the boot link. |
| Disable | Resume disable after cold boot. Re-enroll with no previous startup permission or catalog. Interrupt activation for the other login after publishing the new policy. |
| Uninstall | Confirm only the newly selected login starts. Resume provisioning. Interrupt uninstall after unlinking the boot job, then resume and verify removal of the service, boot link and account access. |

The test starts with local-only applications and verifies empty grants after reboot. Loss of an active external share needs a separate transport test. Without an archive, the test uses two distinct executable images of the same build. The test exercises an OS permission denial on the home directory. It does not exercise an encrypted-home provider, physical hardware, SSH, browser automation or remote authentication.

Before publishing a boot service the installer checks the unified hierarchy and PID 1's cgroup. The installed test masks the cgroup mount for the installer alone. Planning and applying the headless opt-in both refuse this host without touching accounts, units, policy or pending operations. The four-boot on-demand regression also passed all 22 checks.
