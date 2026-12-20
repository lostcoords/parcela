# Private LAN access in the Linux candidate

This opt-in test build serves one selected HTTP service over a private
IPv4 link. It runs without Caddy or a tailnet. The ordinary `native`
build remains loopback-only. Use an isolated test network and disposable
clients. The release gates still apply.

## Provision the link

Build with `cargo build --locked --features native-lan --bin parcela`.
Follow the [installation guide](native-installation.md) for staging.
The Linux guest needs Avahi, the system bus and an existing RFC 1918
address on the specified interface. The administrator manages that
network and the discovery daemon independently of Parcela.

The example guest has a virtual interface named `office`. Only Alice
can request a share. Both users can run local apps.

```yaml
schema: 1
local: {port: 32443}
lan: {interface: office, address: 192.168.52.1, prefix: 24}
accounts:
  - {login: alice, allow_lan: true}
  - {login: bob}
```

Save the policy at a protected root-owned path and inspect the plan
before applying it as the guest administrator.

```sh
/opt/parcela/staging/parcela install --policy /etc/lan.yaml --plan
/opt/parcela/staging/parcela install --policy /etc/lan.yaml
```

The guest uses one unprivileged HTTPS port for both loopback and the
selected private address. A LAN configuration with port 443 is refused.
No wildcard socket, other interface, WAN listener, system trust change
or DNS modification is necessary. A policy update with `allow_lan: false`
withdraws an account's grants. Use `lan: false` to remove the machine
setting. A network change clears prior account permissions. Changing the
link requires stopped runs and a service update.

## Share one running service

```sh
parcela up
parcela share lan web
parcela status
parcela ui
```

Use the checkout directory or select `-w ID`. Always name the service in
scripts and with `--json`. In a terminal, omitting the name selects the
only running HTTP service or prompts you to choose among several. The dashboard offers
**Share on LAN** in the environment and its route details.

At startup an eligible process receives its exact additional origin and
host in `PARCELA_CANDIDATE_ORIGINS` and `PARCELA_CANDIDATE_HOSTS`.
Use those values for the application's own checks where appropriate.
Parcela never rewrites the project's host policy. If the service started
before the account became eligible, review the new configuration and
restart it locally. No project file or environment value grants access.

Sharing creates a private listener on demand. The issuer checks the
registered application binding and the account's independent endorsement
of its exact `.local` name. Wait for `published` before sending the address
privately. `announcing` means discovery is pending. A conflict, an unavailable
Avahi service or a lost interface ends the grant. Inspect the reported
failure, resolve it and make a fresh request. Publication verifies the
route. The visitor still needs to verify the app.

## Approve a visitor

1. The owner opens **Browser access** in the signed-in dashboard. Keep
   the dashboard login link private. Send the root SHA-256 fingerprint
   separately through a trusted channel. It is also in **Settings** and
   `parcela doctor`.
2. Prefer a trusted transfer of the public certificate from
   `parcela trust --export`. A live LAN origin also serves the instructions
   at `/_parcela/certificate` and the public root at `/_parcela/ca.crt`
   before pairing. In the guest, check the downloaded file with
   [OpenSSL](https://docs.openssl.org/3.6/man1/openssl-x509/).

   ```sh
   openssl x509 -inform DER -in parcela-ca.crt -noout -fingerprint -sha256
   ```

   Compare all digits with the owner's fingerprint, ignoring case and
   separators. A page on an untrusted connection cannot establish its own
   authenticity. Stop if the fingerprints differ or the comparison is
   unavailable. Trusting a root affects the client's certificate decisions.
   Use only the intended disposable client profile for these tests.
3. The visitor opens the app URL, selects **Request access** and reads
   the comparison code to the owner. Verify the workspace, service,
   address, peer, code and expiry. Only the owner can approve or deny.
   A pending request expires in five minutes. The code cannot be used as
   a password. The visitor selects **Open app** after approval.
4. Verify the application in that browser. A copied URL does not transfer
   the browser grant. Approval gives access to the selected application,
   including its normal write operations. The application still manages
   its own user login. Never give untrusted people access to a development
   server that can execute project commands.

In **Projects**, choose **Shared** or search for the exact shared address. **Manage access** shows the [latest app response for each active browser](native-private-access.md). An app-side 403 after approval can indicate that the host or user needs permission in the app. Check the exact hostname and the app's log before changing any settings.

## End access

Each share lasts up to one hour. Repeating `up` or `share` keeps the same
deadline. **Revoke access** removes one browser and closes its streams.
**End sharing** removes one endpoint. To end all active grants on a
particular run while keeping it local, use the run ID from JSON status.

```sh
parcela --json status
parcela unshare --if-run "$RUN"
```

A stale run ID cannot stop a replacement. Stopping the run, losing the
exact verified service, changing the authorized network, losing the
agent, or rebooting ends access. A restored service requires a new share.
A policy edit revokes admission first. The discovery worker checks its registration on a separate loop. When discovery withdrawal is pending, admission has closed but the
previous name can still be visible. Check Avahi and retry the same
withdrawal. Parcela will not reuse that name while the worker is active.

The edge permits eight share records per enrollment and runs up to 64
discovery workers. A pending worker remains charged. Each enrollment has
32 private TLS connections, separate local connections and a separate
dashboard allowance. Admitted app streams still consume the account's
configured stream budget.

## Isolated verification

The signed Arch bootstrap and all five packages need adjacent signatures.
The browser run additionally requires the same installed Chromium, Brave,
NSS, Node and offline npm cache as the [browser suite](native-rails-evidence.md).
The harness stages test runtimes in a RAM-only guest. It never connects
the guest to a host network.

```sh
scripts/check-native-lan
scripts/check-native-lan-vm "$ARCH" "$PYTHON" "$OPENSSL" "$AVAHI" "$LIBDAEMON" "$EXPAT"
scripts/check-native-lan-vm --browsers "$ARCH" "$PYTHON" "$OPENSSL" "$AVAHI" "$LIBDAEMON" "$EXPAT"
```

On 19 December 2026 the namespace suite verified competing Avahi daemons,
an unrelated link, exact address and ALPN, wrong peers, link replacement
and daemon loss. The installed systemd guest passed 11 groups including
owner and peer checks, policy removal, stale configuration decisions,
the public certificate, stream cancellation, a delayed Avahi reset and
32 held HTTP/2 sessions alongside a second account. Separate probes sent
real multicast queries from the visitor network.

Chromium and Brave each drove the installed dashboard as Alice and a
visitor browser as Bob inside the visitor network namespace. The test
compared the codes, loaded the app through TLS, checked filtered cookies,
observed event-stream cancellation on revocation, ended the share and
checked the same local run. The browser suite maps the exact approved
name to the virtual address and uses temporary NSS profiles. It does
not establish client-specific mDNS resolver support, physical LAN
compatibility, macOS or port 443.
