# Private review service

**Gate E is closed.** The Linux x86-64 candidate can install a private
read-only inbox. The installed CLI, dashboard and review service cannot
start a guest. The isolated browser checks exercise the full launch with
synthetic approval. An independent maintainer must still approve the exact
private PR for the live proof.

## Install the inbox in a disposable machine

Use a `native-review` build on Linux x86-64. It includes `native-tailnet`.
Enroll the [single device](native-tailnet-enrollment.md) first. The inbox
uses operator domains on that device. It needs neither dashboard pairing
nor a separate Tailscale Service. Plan for two separate registrable sites
isolated from your apps. The control site has a single exact name. Reserve
the other site exclusively for fresh one-label preview hosts.

1. Provide a dedicated local system account and group named `parcela-review`
   with the same unused number in 1–999, no other members or groups, no
   login, home `/nonexistent` and a nologin shell. Leave this account out
   of the Parcela login list. Reserve its ID even while access is disabled.
   The operator manages this identity.
2. Provide `/var/lib/parcela/review` as a protected root-owned directory.
   Its `credentials` directory belongs to the review account with mode 0700.
   Place the [GitHub App](native-review-github.md) client secret in
   `client.secret` and its RSA private key in `github.pem` there. Each file
   must belong to that account with mode 0400 or 0600. Use the exact callback
   `https://review.parcela.test/github/callback` for the example below.
   Never put credentials in policy, command arguments or project files.
3. Configure [operator DNS and certificates](native-tailnet-enrollment.md)
   for the control name and the preview wildcard. Restrict access to the
   approved private devices. The edge verifies the node and user on the live
   channel. A link cannot authorize another peer.
4. Add `review` to the **complete** `tailnet` selection in the root-owned
   policy. Use `names: domains`. Replace every fixture value below. The
   owner is an enabled local login. Peers map stable node IDs to numeric
   tailnet user IDs. GitHub uses the installation ID, repository ID and
   numeric account IDs. The installation ID differs from the App ID.

```yaml
# Fragment inside tailnet, alongside the device identity and other grants
names: domains
review:
  owner: alice
  control: review.parcela.test
  zone: apps.preview.test
  peers: {vm-peer-1: 201}
  github:
    client_id: FixtureClientId
    installation: 24
    repository: 42
    slug: hidden/repository
    authors: [3]
    reviewers: [2]
```

Preview `parcela install --policy /absolute/path --plan` from the trusted
administrator context. Inspect the jobs, paths, audience and any withdrawn
access. Apply the same policy without `--plan` after verifying the changes.
The installer refuses `github.execution`. It provisions `parcela-review.service`
without KVM access. The root-owned settings and peer list in
`/etc/parcela/review` are readable by separate groups. The service account
cannot change the peer list and the edge cannot read the signing key.

Only the selected login gets a **Pull requests** link in the local dashboard
and `parcela doctor`. Check sign-in and inbox access on the private site.
The link alone cannot establish readiness. The control page separates
inbox access, login, approval, verified source, runtime, available capacity
and optional Checks reporting. GitHub write access is unnecessary.

To withdraw the inbox, review and apply the full private policy without
`review`. Omitting the whole `tailnet` field retains surviving grants. Disablement and uninstall retain the operator's service identity,
credentials, DNS and certificate material. Retire these independently.

## What a reviewer sees in the launch test

1. Open the stable control link for a repository and PR. Visiting it runs
   no project code. Sign in with GitHub and refresh the inbox explicitly.
   A listing-only service can show pull requests without a guest runtime.
2. Check approval. The service verifies the reviewer, repository, author,
   branch, independent review, exact head and base. Inspect the commit,
   source directory, recipe, image digest, resources and available slot.
   Approval expires. An occupied slot never creates a queue.
3. Confirm that you trust the frontend to run **in this browser**. Browser
   code can make network requests and disclose data. Use a dedicated site
   and disposable inputs. An offline VM cannot make frontend code safe.
4. Choose **Launch and open**. A new trusted progress tab waits for fresh
   authorization and a ready app. Keep the original review tab to stop the
   guest. If the browser prevents opening a tab, allow tabs on the control
   site and confirm again. **Open preview** resumes an existing launch.
   Once the one-use form leaves the service, it cannot be sent again.
   If the handoff fails, stop the VM and review a fresh launch.
5. The app opens at the root of a fresh HTTPS host. Closing its tab leaves
   the VM running. Stop it from the original tab or sign out. Previously
   received code and browser data can survive withdrawal.

## Who owns the channel

![The edge verifies the device and routes browser traffic. Only the review service talks to GitHub and manages the guest.](../docs/app/views/diagrams/native-review.mmd)

The installation supplies the same assignment to both processes. It pins
the installation, policy revision, enrollment, exact control name and
distinct non-root UIDs. A private setgid directory at `/run/parcela/review`
belongs to the reviewer service with the edge group and mode 2750. The
review service holds its exclusive lock through worker shutdown. The edge
initiates every connection to `control.sock`, mode 0660. Both sides verify
kernel peer credentials. The browser never speaks this protocol.

A persistent registration binds the monitored reviewer to the edge process
and a fresh service-generated ID. The service rejects another process,
version, assignment, detached ID or unknown operation. Loss of the link
invalidates outstanding login challenges, sessions and guest admission.
Each browser request uses one short-lived connection. No IPC operation
accepts a host address, filesystem path, executable or upstream port.

Only the exact confirmation can continue as a private launch channel.

| Step | Required outcome |
| --- | --- |
| Confirm | Consume one browser-bound operation. Check approval again and reserve the only [durable slot](native-review-budget.md). |
| Reserve | The edge registers a fresh preview origin only after [private DNS and operator TLS](native-review-edge.md) checks. |
| Prepare | Verify sealed image inputs and [source bytes](native-review-source.md), revoke the contents token and recheck authority before boot. A failed revocation discards the result. |
| Publish | The service checks GitHub again after boot. The edge binds the grant to one live peer, session and guest channel. A single-use form posts from the trusted site to the exact preview origin. |
| Serve | Each app connection is bound to that run and opens one [guest stream](native-review-channel.md). No account agent or dashboard handles app bytes. |
| Withdraw | Close admission and drain. Require a receipt before releasing the guest slot. If publication might have happened and drain is unconfirmed, terminate the guarded guest and leave a recovery record. |

A positive GitHub decision lasts at most 20 seconds from the start of its
check. The service starts renewal at eight seconds and sends heartbeats
every 250 ms. The edge caps its own five-second lease at the absolute
boot-clock deadline. Delays cannot extend a decision. Explicit Stop,
logout and peer loss interrupt preparation. Provider calls release shared
session locks before network I/O. Only one inspection or confirmation may
publish state for the same browser at a time.

An ambiguous installation token reply is an operator warning. A lost
acknowledgement can leave a read-only token valid. The service records
the operation and reason without the provider payload, retains the latest
warning for its lifetime and warns the reviewer. Contents reads also
record the outcome in the machine budget. A successful later read cannot
resolve an earlier unknown outcome. Check the App installation privately.

## Reproduce

Start with the [installed device check](native-private-access.md#run-the-disposable-checks).
The `--reviews` mode verifies the installed role, private socket, protected
policy files, sign-in redirect, restart, boot and removal without following
the GitHub redirect. It has no internet connection. The following tests
exercise the controller with synthetic provider responses and real guests.


Use a non-root Linux x86-64 account with KVM, user namespaces, Bubblewrap,
QEMU, the [signed guest inputs](native-review-channel.md#reproduce-on-a-disposable-linux-x86-64-host)
and the locked browser dependencies. Choose a free loopback port for the
single-account checks. The test runner creates temporary trust stores.

```sh
scripts/check-native-review-control-vm 35179 --listing-only
for browser in /usr/bin/chromium /opt/brave-bin/brave; do
  PARCELA_CHROMIUM_EXECUTABLE="$browser" scripts/check-native-review-control-vm \
    35179 "$BOOTSTRAP" "$PYTHON" "$OPENSSL"
done
```

The [roles check](../scripts/check-native-review-roles-vm) needs nested KVM
and signed packages for Bubblewrap, QEMU, SeaBIOS and their dependencies.
The Arch bootstrap and every package need an adjacent `.sig`. Pass the
QEMU packages as separate arguments. Use an array in Bash.

```sh
scripts/check-native-review-roles-vm "$BOOTSTRAP" "$PYTHON" "$OPENSSL" \
  "$BUBBLEWRAP" "${QEMU_PACKAGES[@]}"
```

This creates a RAM-only guest with no network adapter. It runs the edge,
review service and sandboxed browser as three different users. Only the
review service can access KVM or its working directory. Access to its
control socket fails from the browser account. The application runs in
another guest with a private data channel. The operator certificates are
temporary. GitHub sign-in, private DNS, peer metadata and provider replies
are synthetic. The separate [live private repository check](native-review-github.md#private-repository-check)
cannot launch code.

See the [evidence ledger](native-ingress-evidence.md) for the tested revisions.
Keep B10–B12 and N10 open for installed lifecycle and recovery, private
device and operator coverage, real independent approval, browser consent,
measured revocation, and physical reboot and suspend evidence. Optional
GitHub Checks writes are disabled.
