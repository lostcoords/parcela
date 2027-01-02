# Private dashboard and app access

Use a disposable Linux installation for these checks. The ordinary native
build works offline. It has no embedded network dependency. An operator can
build `native-headless` for user services that start at boot, `native-lan` for a
private link, or `native-tailnet` for a single installation device and
headless accounts. For the [private review inbox](native-review-control.md#install-the-inbox-in-a-disposable-machine)
the Linux x86-64 `native-review` build includes `native-tailnet`. LAN and
tailnet can be compiled together. Each feature
requires explicit policy. None is enabled by a checkout.

The [local setup](native-installation.md), [boot policy](native-headless-boot.md)
and [device enrollment](native-tailnet-enrollment.md) precede browser
approval. Start with a fresh installation or [upgrade from a local core build](native-headless-boot.md#reproduce-in-isolation).
The browser profile snapshot uses version 3. The edge dispatch catalog uses version 2. Dashboard authorizations have their own generation. Older
experimental device approvals are incompatible. Never delete an existing
account or device registry to bypass a refusal.

## Pair a control browser

From the Mac, run `ssh -t tower parcela ui --pair` as the enrolled owner.
Open the one-use link in the Brave profile you want to use and choose
**Approve this browser**. On another device, you can open the dashboard
address and enter the eight-letter pairing code instead. With that method,
check the account, hostname, peer and user ID in SSH and type the
comparison code shown in your browser. Press Enter without a code to
cancel a comparison. Keep the link and pairing code private.
The invitation lasts five minutes. When the dashboard opens, close SSH.

Bookmark the dashboard address. The same profile on that Mac can now
open it directly. A fresh session still requires [proof from the approved
profile](native-browser-approval.md). Anyone with access to the unlocked
profile can use the dashboard. The Mac needs Tailscale and Brave. It
needs no local Parcela installation, tunnel, domain or shared app.

`ssh tower parcela ui` reads the verified private bookmark without a
terminal. Use `ssh -t tower parcela ui` for the interactive menu. Press
`p` then Enter to pair a browser, `l` then Enter for a host-local link,
or just Enter to leave. A local pipe outside SSH and `--json ui` produce
a one-use local sign-in link. Keep that link on the server.

In **Settings**, review the paired node and user before revoking
a device. The signed-in browser may revoke itself. From the account CLI,
`parcela ui --devices` lists approvals, channel status and the latest 64
decisions. `parcela ui --revoke NODE` suspends access when the private
channel is unavailable. A `pending` result requires the same command after
reconnection to confirm removal. A pending suspension grants no access.

The [networkless proof](#run-the-disposable-checks) uses Linux browsers.
The [live check](#live-dashboard-result) uses Brave on a Mac. Both use a
virtual authenticator and a guest terminal.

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
  listener. The installation host must resolve the exact app hostname to
  one or more of the device's pinned addresses. A missing, mixed or stale
  answer prevents publication. Missing, expired, mis-scoped or untrusted
  credentials also prevent publication.

The edge rechecks each shared operator hostname every five seconds.
If DNS stops matching or the lookup times out, the affected grant ends
and its streams close. For `private_dns_unavailable`, ask the administrator
to verify the wildcard and any overrides on the installation host. Make
a fresh share after the repair. Clients still need their own working DNS.

For an active operator domain, `shares[].certificate` reports the current
chain's state and expiry. A failed reload shows `renewal_pending` in
`parcela --json status` and a warning under **Needs attention**. The previous valid
chain stays in use. Replace the certificate and key before expiry. The
edge checks for a replacement every 30 seconds. A successful reload clears
the warning without changing the grant or closing streams. Expiry closes
access. The edge never substitutes a Service or the local issuer.

Name the service in scripts and with `--json`. A terminal can select the
only running HTTP service or prompt for a choice.

For one approved endpoint, use **Share on Tailscale** in the dashboard or
`parcela share tailnet SERVICE`. For the [LAN path](native-lan.md) use
`parcela share lan SERVICE` and verify the installation trust fingerprint
separately. A single endpoint can have one external audience. End the old
grant before changing audiences. A tailnet share stays available until the
run stops, the owner ends sharing or the edge loses the required evidence.
For an account with private access, the user service shares each healthy
HTTP service once per run, through the same checks. It saves that decision
before asking the edge, so an ended or uncertain share never returns until
the next run. The owner can turn this off under **Sharing**.
Repeating a share keeps its original grant. A tailnet approval lasts until
the owner revokes it. The edge stores a digest of the browser credential
with the verified device and user, for that app's permanent name. Ending a
share or restarting the app keeps it. Retiring the checkout deletes it.
LAN sharing keeps its existing one-hour limit and remembers nobody.

Wait for `shares[].state` to reach `published`. Send the exact URL
privately. In **Sharing**, compare the visitor code and identity
before approving access. A device paired with the owner's dashboard opens
that owner's apps without a request. Revoking the device ends this within
two seconds. Another owner's app still treats it as a visitor.
Paired dashboards let you copy a local URL but never link it, because it
would address the browser's own computer. Choose **Share to open here**,
then **Open shared app** once the tailnet grant is published. An operator-assigned
short address redirects to that exact app. The link opens a
separate tab. This does not enroll a visitor or send a sign-in token.
Each visitor can be revoked separately. An operator policy, a domain name
or a network login alone cannot authorize the browser.

If a network cannot publish an address or confirm withdrawal, **Needs attention**
shows the service, the network and a suggested action. Open the
checkout to inspect that grant. A sharing issue can appear while the
local app is ready. A new request marked `announcing` or `verifying` still
needs confirmation. Wait before giving out a link.

Find a published endpoint in **Projects** with **Shared** or search for its private address. Open its checkout. Under **Who can open it**, each active browser has a **Last app response**. It records the most recent final HTTP status received from the app and when the edge saw it. Responses to background requests count too. The observation stays in memory for that browser grant and leaves with it. It contains no path, request headers, cookies or content. It never marks a second device verified.

An initial request for access can receive HTTP 403 before reaching the app. This creates no app response. If an approved browser reports HTTP 403 under **Last app response**, check the app's sign-in and its allowed hosts for the exact origin. Test the local URL separately. Ask the visitor to confirm that the page works.

Use **End sharing** for one grant. To end every grant of a specific run,
use `parcela -w ID unshare --if-run RUN`. Local processes continue.
Admission closes before stream or network cleanup completes. An
unconfirmed advertisement blocks reuse of the name. Check
`parcela -w ID status` for progress. To retry cleanup for one grant,
open its checkout in `parcela ui` and choose **Clear notice**. A failed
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
scripts/check-native-device-vm --reviews "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
transport/tsnet/check --edge
```

To exercise worktree actions in paired Brave, add the signed Git package and its dependencies to the first command.

```sh
scripts/check-native-device-vm "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL" "$GIT_PACKAGE" "$ZLIB_NG"
```

Check for two additional passes. Brave creates a stopped sibling, removes its registration and registers the same folder again. A change on disk invalidates approval to delete it. A fresh confirmation removes only the clean worktree. The [installed checkout fixture](native-worktrees.md) covers jj separately.

The guest has no external interface. Its separate build uses a
[synthetic SDK archive](../tests/fixtures/embedded/README.md), a test
certificate verifier and accelerated dashboard renewal. The normal build
cannot select the fixture. Test both dimensions separately. The SDK test
uses the real library and isolated network state.

Exercise installation without enrollment using the same [release archive](native-package.md)
as the LAN checks and the live device image builder. Keep the adjacent `.sha256`
file. The installer check requires exactly `native-lan,native-tailnet` in addition
to the native core.

```sh
ARCHIVE=$(scripts/package-native --features native-lan,native-tailnet)
scripts/check-install-vm --archive "$ARCHIVE" "$BOOTSTRAP" "$PYTHON" "$SUDO_PACKAGE" "$OPENSSL"
```

| Check | What it exercises |
| --- | --- |
| Two boots | Two user services without interactive logins, independent browser credentials, three restored tabs sharing one proof per profile, interrupted approval, targeted revocation, offline suspension and cold reconnect |
| `--apps` | Two Services, separate browser approvals, cookie boundaries, SSE revocation, two wildcard zones, guest DNS loss, missing and wrong operator PEMs, failed renewal and repair |
| `--recovery` | Missing Service approval, cancellation during activation, delayed withdrawal, an unaffected sibling event stream and account, failed withdrawal, local reuse and verified device reopen |
| `--logout` | Busy workspace refusal, interrupted withdrawal, helper parent death, failed sign-out, cold boot during removal, retry, policy disablement, a lost reply and explicit administrator confirmation for the matching device only |
| `--reviews` | Installed read-only inbox, service ownership, peer policy, private login redirect, recovery, second boot, removal and retained credentials |
| [`--review-vm`](native-review-control.md#installed-vm-check) | Additional nested KVM packages, installed service, synthetic GitHub, browser consent, interruption and cold boot |
| `--edge` | Isolated SDK peers, live and persisted advertisement state, publication failure and completion receipts under the Go race detector |

Supply `--previous GUEST_BINARY` immediately after `--logout` to exercise a real upgrade before removal. Use an earlier, separately built [synthetic guest executable](../tests/fixtures/embedded/README.md#stage-a-dedicated-build) with the same fixture protocol. The guest first verifies that the staged replacement cannot uninstall the older device.

N9 and N12 remain closed. The live dashboard check does not establish app
sharing, both direct and relayed paths or renewal.
The isolated checks need no administrator action on a personal host.

## Offline Mac browser and local dashboard

This check uses one disposable Linux VM without a network adapter. A
separate Mac runs headless Brave in a fresh profile. The same browser
context keeps two tabs open. The Mac tab talks to a temporary unprivileged
account and the native loopback HTTPS listener. Its health response omits
installed service diagnostics. The other tab reaches the VM over a private
SSH standard I/O stream and a virtual serial port. It uses the regular
dashboard, a synthetic device peer and a fresh Brave profile.

Use an authorized Mac with Brave, Node, Python and Rust. Work under a
new directory with mode 0700. Copy only the candidate source from the
same revision. In the source root on that Mac run the following.

```sh
umask 077
work=$(mktemp -d /private/tmp/parcela-XXXXXXXX)
driver="$work/private-browser"
mkdir "$driver"
cp tests/fixtures/hmr/package{,-lock}.json scripts/live/native-{live,device}-browser.mjs \
   scripts/live/native-mac-*.mjs "$driver/"
(cd "$driver" && npm ci --ignore-scripts --no-audit --no-fund &&
  node --test native-mac-transport.test.mjs)
cargo test --locked --lib --no-run --message-format=json >"$work/build.json"
binary=$(python3 -c '
import json, sys
path, = [m["executable"] for m in map(json.loads, sys.stdin)
         if m.get("executable") and m["profile"]["test"]]
print(path)' <"$work/build.json")
install -m700 "$binary" "$driver/local-dashboard"
printf '%s\n' "$driver"
```

On the Linux builder use the same signed inputs as the other offline
checks. Pass the verified SSH alias and the absolute driver directory
printed above. No tailnet key or client is needed.

```sh
scripts/check-native-device-vm --mac-client "$MAC_ALIAS" "$DRIVER" \
  "$BOOTSTRAP" "$PYTHON" "$OPENSSL" "$SUDO_PACKAGE"
```

The driver checks each test CA and hostname before accepting the two
ephemeral public keys in that headless browser only. Neither host adds
a CA to its trust store. The test checks the original local session on
each remote step, including Start, Stop, reboot, sign-in and revocation.
It closes the temporary listener and browser. Remove the temporary driver
and build output after testing. This proves client coexistence under the
fixture. SSH supplies the test transport. Direct device routing,
macOS service installation and a real cold boot still require
separate verification.

## Live dashboard result

This result covers the earlier passkey implementation. For the new
profile-specific approval see [browser checks](native-browser-approval.md).

On 20 December 2026, the third authorized disposable Linux installation
passed the two-boot check with the `f56594e1fc41` archive. A separate Mac
ran headless Brave with a fresh profile and virtual authenticator. A
temporary network rule limited access to that Mac on TCP 443. The Mac
verified the installation's peer identity and reached its private DNS name
over trusted HTTPS without a tunnel or changes to browser trust.

The first attempt exposed a cross-signed four-certificate path. The second
exposed an assumption that the SDK includes its own machine approval flag
on remote peers. The corrected verifier accepts the complete validated
chain, and the transport checks the live connection and peer identity.
Both failed installations signed out and were removed before a retry.

The final run checked a declined pairing, approval in the guest terminal,
sign-in, app start and stop, and a cold boot. The browser lost its old
session, signed in again and lost access on revocation. A new sign-in also
failed. Uninstall signed out the device. The operator removed the expired
entry and restored the original policy after each attempt. The Mac and
administration console confirmed that no test device remained.

This verifies a dashboard reachable directly in the browser. It does not
distinguish the underlying direct and relayed network paths. A guest
terminal and virtual authenticator leave the physical sign-in experience
unverified. The [Tower pilot](native-ingress-evidence.md#private-dashboard)
records the separate operator installation.

## Optional Mac client and disposable device

This operator test is separate from the networkless suite. It boots an
x86-64 Linux guest with a private task disk, user-mode networking and no
forwarded ports. Its initial check connects to the public SDK control
endpoint over TLS. Routes to the host gateway, common private networks,
metadata and the host's tailnet are blocked inside the test VM. Use only
with trusted fixtures on an authorized network. This VM is never a
boundary for untrusted PR code.

Build an inert image from a [verified Linux archive](native-package.md)
with `native-lan,native-tailnet`. Supply matching signed Arch packages and
a readable running kernel. Use new paths under a private temporary root.
Keep the image and disk together for the duration of the check.

```sh
umask 077
proof=$(mktemp -d)
scripts/check-native-live-device-vm "$proof/build" "$ARCHIVE" "$BOOTSTRAP" "$PYTHON" "$OPENSSL"
python3 -I -S scripts/live/native-live-host.py preflight "$proof/build" "$proof/preflight"
```

The preflight installs locally, starts and stops the synthetic project,
boots a second time and removes the installation. It passes no key and
creates no device. To include a client, prepare a dedicated temporary
directory matching `/private/tmp/parcela-*/private-browser` on an authorized
Mac with Brave, the Tailscale app, Python and Node already available.
Place [the browser driver](../scripts/live/native-live-browser.mjs),
[its shared module](../scripts/live/native-device-browser.mjs) and
`tests/fixtures/hmr/package{,-lock}.json` there. Install those locked test
dependencies in that directory with `npm ci --ignore-scripts --no-audit`.
Use a verified SSH alias and add `--client ALIAS --client-dir DIRECTORY
--tailnet EXACT_NAME` to the preflight command. This reads client status
and starts headless Brave in a fresh profile.
It cannot verify actual dashboard access without an enrolled device.

### Before using a key

Get explicit permission for one test device and a publicly logged random
HTTPS name. Confirm a dedicated, unused test tag with network policy limited to
the intended client and device on TCP 443. Verify HTTPS support, tailnet
identity and DNS independently. Use one single-use, non-reusable,
non-ephemeral key for that tag, in a private owner-only file outside any
checkout. Its contents cannot prove the tag or policy. Do not send it
through chat, environment variables or arguments. Never use a personal
Tailscale login as the installation's identity.

With those prerequisites, run `python3 -I -S scripts/live/native-live-host.py
enroll --help` to review the options. Use the same build, **a new disk
directory**, the client options, `--tag`, `--key-file` with the path only,
and `--acknowledge-public-name`. Enrollment is explicit. The driver
compares the receipt with the client's independent view of the device
before granting any dashboard access.

The test uses the guest's terminal to compare the code, node and user.
It attempts a rejection, enrollment, dashboard start and stop, a cold boot,
fresh login and revocation, then requires a logout receipt on uninstall.
A guest pseudo-terminal does not exercise a person's SSH session. The test never changes host trust,
host services, tailnet policy or existing Serve rules.

A dashboard timeout reports a readiness reason from the guest. A failed
Brave connection reports a recognized network error when available. Both
fail the proof. Check the retirement result independently of the failure.

On interruption preserve the exact build and private disk. Use
`python3 -I -S scripts/live/native-live-host.py retire BUILD STATE` to
resume cleanup of that pinned device. The driver never supplies a second
key or attests to external removal. If retirement cannot be confirmed,
keep the receipt and reconcile it with the tailnet administrator. Verify
the external device record separately before disposing of test state.
Certificate Transparency records persist after logout.
