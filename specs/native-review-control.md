# Private review service

**Gate E is closed.** The Linux x86-64 candidate connects a trusted control
site, a read-only GitHub App, a private HTTPS edge and a disposable VM. The
installed CLI and dashboard cannot launch a PR. Run the isolated checks
below. A passing simulated identity never authorizes a real launch.

## What a reviewer sees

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
