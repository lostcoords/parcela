# Private dashboard and app access

The Linux candidate runs on a disposable installation. The ordinary native
build works offline. It has no embedded network dependency. An operator can
build `native-headless` for boot-time account agents, `native-lan` for a
private link, or `native-tailnet` for a single installation device and
headless accounts. LAN and tailnet can be compiled together. Each feature
requires explicit policy. None is enabled by a checkout.

The [local setup](native-installation.md), [boot policy](native-headless-boot.md)
and [device enrollment](native-tailnet-enrollment.md) precede browser
approval. Use a **fresh candidate installation** for private access. The
unreleased account credential snapshot and edge dispatch catalog now use
version 2. Dashboard authorizations have their own generation. Older
experimental device approvals are incompatible. Never delete an existing
account or device registry to bypass a refusal.

## Pair a control browser

The intended Tower workflow uses one trusted terminal on the server. SSH
can provide that terminal. Keep the Mac's local dashboard on its loopback
name and use the installation device name for the remote one.

1. As the enrolled account, run `parcela doctor`. Check the private
   dashboard URL, certificate status and account connection. If the device
   is offline, resolve that first. A local project can still run.
2. Run `parcela ui --pair` in the interactive server terminal. In Brave
   visit the exact HTTPS device origin shown. Check the certificate.
   Choose **Pair this device** and create a passkey.
3. Compare the host, account, network identity, user number and code on
   the trusted displays. Type the matching code in the terminal. Press
   Enter without a code to cancel. The invitation expires after five minutes.
4. Sign in at the device URL with the passkey. The pairing terminal can
   now close. The URL contains no capability. Each new session requires
   authentication, including after reboot. No SSH tunnel, worktree Service,
   custom domain or shared local sign-in link is part of this flow.

In **Browser access**, review the paired node and user before revoking
a device. The signed-in browser may revoke itself. From the account CLI,
`parcela ui --devices` lists approvals, channel status and the latest 64
decisions. `parcela ui --revoke NODE` suspends access when the private
channel is unavailable. A `pending` result requires the same command after
reconnection to confirm removal. A pending suspension grants no access.

The [installed proof](#run-the-disposable-checks) uses a guest terminal
and virtual authenticators in Linux browsers. It does not establish that a
physical Mac, a live tailnet or the SSH workflow has passed N12.

## Share an app deliberately

Start the service locally and inspect its exact assigned origins.

```sh
parcela --json up
parcela --json status
parcela --json doctor
```

The optional `tailnet_candidate` address is a launch input. Starting an app
never requests a Service certificate or publishes the address. A changed
origin requires a reviewed local restart. The app's own allowed-host and
callback policy must also accept the new origin. Parcela forwards the
actual hostname. It leaves a rejected request rejected.

- With **Services**, give the administrator the exact planned opaque name.
  They must configure TCP 443, the correct VIPs, one approved host and the
  intended clients. Check the assignment in the tailnet administration
  system and in the installation policy. The local assignment alone is
  insufficient. Public certificate issuance can disclose the full name.
- With **domains**, use the assigned account zone, private wildcard DNS and
  an operator-provisioned certificate and key. All names use the one device
  listener. Missing, expired, mis-scoped or untrusted credentials prevent
  publication. The edge never substitutes a Service or the local issuer.

For one approved endpoint, use **Share on tailnet** in the dashboard or
`parcela share tailnet SERVICE`. For the [LAN path](native-lan.md) use
`parcela share lan SERVICE` and verify the installation trust fingerprint
separately. A single endpoint can have one external audience. End the old
grant before changing audiences. Repeating an active grant preserves its
deadline.

Wait for `shares[].state` to reach `published`. Send the exact URL
privately. In **Browser access**, compare the visitor code and identity
before approving access. A paired control device still needs app approval.
Each visitor can be revoked separately. An operator policy, a domain name
or a network login alone cannot authorize the browser.

Use **End sharing** for one grant or `parcela unshare --if-run RUN` to end
all grants of that run. Local processes continue. Admission closes before
stream or network cleanup completes. An unconfirmed advertisement blocks
reuse of the name. Check `parcela doctor` and retry withdrawal. A failed
Service withdrawal requires verified recovery of the same device. After
retiring a stopped checkout, ask the administrator to check the listed
`svc:app-…` definitions and remove obsolete assignments. Parcela preserves
the reservation and never edits the external control plane.

## Run the disposable checks

Use a Linux x86-64 KVM builder as an ordinary user. Supply signed Arch
archives with the adjacent signatures and the matching kernel modules.
Prepare the [Go build inputs](embedded-tsnet.md) and browser dependencies
in advance. The VM runner creates test accounts and a private CA only in
the guest. For the browser modes use the binaries supported by
`scripts/live/native-browser-runtime.sh`.

```sh
scripts/check-native-device-vm "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
scripts/check-native-device-vm --apps "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
scripts/check-native-device-vm --recovery "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
scripts/check-native-device-vm --logout "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
transport/tsnet/check --edge
```

The guest has no external interface. Its separate build uses a
[synthetic SDK archive](../tests/fixtures/embedded/README.md), a test
certificate verifier and accelerated dashboard renewal. The normal build
cannot select the fixture. Test both dimensions separately. The SDK test
uses the real library and isolated network state. The
`scripts/check-install-vm --tailnet-archive` variant exercises installation
with the real archive linked and no enrollment.

| Check | What it exercises |
| --- | --- |
| Two boots | Two account agents without interactive logins, independent browser credentials, interrupted approval, targeted revocation, offline suspension and cold reconnect |
| `--apps` | Two Services, exact peer and destination routing, distinct app approval, cookie boundaries, SSE revocation, absent and wrong operator PEMs, wildcard publication and withdrawal |
| `--recovery` | Missing Service approval, cancellation during activation, delayed withdrawal, an unaffected sibling event stream and account, failed withdrawal, local reuse and verified device reopen |
| `--logout` | Busy workspace refusal, interrupted withdrawal, helper parent death, failed sign-out, cold boot during removal, retry, policy disablement, a lost reply and explicit administrator confirmation for the matching device only |
| `--edge` | Isolated SDK peers, live and persisted advertisement state, publication failure and completion receipts under the Go race detector |

Supply `--previous GUEST_BINARY` immediately after `--logout` to exercise a real upgrade before removal. Use an earlier, separately built [synthetic guest executable](../tests/fixtures/embedded/README.md#stage-a-dedicated-build) with the same fixture protocol. The guest first verifies that the staged replacement cannot uninstall the older device.

N9 and N12 remain closed. Required external checks include a dedicated
tailnet with a real operator, approved direct and relayed connections,
actual private DNS, live issuance and renewal, logout, a host with its own
network identity, and a fresh approved Mac browser on a separate machine.
No administrator action on a personal host is required to run these
isolated checks.
