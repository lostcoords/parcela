# Private review service

**Gate E is closed.** The Linux x86-64 candidate can install a private
read-only inbox. Only the [installed VM check](#installed-vm-check) and
its supporting tests enable launch. They use synthetic approval. The CLI
and owner dashboard do not launch PRs. Live verification still needs an
independent maintainer to approve the exact private PR.

## Install the inbox in a disposable machine

Use a `native-review` build on Linux x86-64. It includes `native-tailnet`.
Enroll the [single device](native-tailnet-enrollment.md) first. The inbox
uses one exact operator hostname with private DNS and HTTPS. Keep its
registrable domain separate from trusted apps. The inbox works without
a wildcard, a second domain, dashboard pairing or a Tailscale Service.
The edge cannot allocate a preview name on a read-only enrollment.

Use a fresh disposable installation. Older prototype inbox records contained
a required `zone` field. The current policy rejects them. Keep the credentials
and any retained operator data separate from the disposable installation.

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
   for the exact control name. Restrict access to the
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
The `native-review` inbox installer refuses `github.execution`. It provisions `parcela-review.service`
without KVM access. The root-owned settings and peer list in
`/etc/parcela/review` are readable by separate groups. The service account
cannot change the peer list and the edge cannot read the signing key.

Only the selected login gets a **Pull requests** link in the local dashboard
and `parcela doctor`. Check sign-in and inbox access on the private site.
The link alone cannot establish readiness. The control page separates
inbox access, login, approval, verified source, runtime, available capacity
and optional Checks reporting. GitHub write access is unnecessary.

At `43d69d6bfd40` all 14 installed `--reviews` checks passed across two
networkless Linux boots. The guest supplied only the control leaf. The
installer rejected a zone on its own, and the service had no KVM access.
The inbox recovered after the review process exited, the peer list was
temporarily unavailable and the guest rebooted. The test also withdrew
the inbox while preserving the dashboard, then enabled it without the
dashboard. Device and GitHub identities were synthetic.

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
   Approval expires. An occupied slot offers a fresh check when it clears.
   There is no queue. A missing image, runtime, budget or service limit
   leaves launch disabled and shows the signed-in reviewer what needs attention.
3. Confirm that you trust the frontend to run **in this browser**. Browser
   code can make network requests and disclose data. Use a dedicated site
   and disposable inputs. An offline VM cannot make frontend code safe.
4. Choose **Launch and open**. A new trusted progress tab waits for fresh
   authorization and a ready app. Keep the original review tab to stop the
   guest. If the browser prevents opening a tab, allow tabs on the control
   site and confirm again. **View preview** resumes an existing launch.
   Once the one-use form leaves the service, it cannot be sent again.
   If the handoff fails, stop the VM and review a fresh launch.
5. The app opens at the root of a fresh HTTPS host. Closing its tab leaves
   the VM running. Use **View preview** on the control page to see its
   address again. Enter it in a new tab in the same browser profile. A
   link from the control site would omit the preview’s Strict cookie.
   No second ticket is issued. The address alone cannot admit a different
   profile or extend the deadline.
6. Refreshing the inbox in the same session keeps **View preview** and
   **Stop** available for the active guest, even if the PR leaves the list.
   Stop the guest from the trusted page or sign out. Previously received
   code and browser data can survive withdrawal.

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

### Installed VM check

Use the same signed packages as the roles check plus `sudo`. This builds
`native-review-vm` in a private staging directory. Never install this
fixture on a development machine. Release archives exclude this feature.
Only the isolated execution policy sets `review.zone` alongside the
explicit VM selection. It requires a second registrable domain dedicated
to fresh one-label preview names, wildcard DNS and an exact wildcard
certificate. The installed inbox rejects a zone on its own.

```sh
scripts/check-native-device-vm --review-vm "$BOOTSTRAP" "$PYTHON" "$OPENSSL" \
  "$SUDO_PACKAGE" "$BUBBLEWRAP" "${QEMU_PACKAGES[@]}"
```

The [guest driver](../scripts/live/native-review-installed.py) boots a
Linux systemd machine twice without a network adapter. It keeps installation
state on a disposable disk. A temporary issuer signs the local HTTPS
provider, control site and wildcard. Only the staged binary trusts this
issuer. A fixed loopback DNS responder supplies the guest's private zone.
The GitHub App key, signed-in reviewers, source, peers and device are
synthetic. The host supplies no repository credentials.

The administrator chooses one owner and one private review policy. The
test adds an explicit `tailnet.review.github.execution` object to that
same installation. The browser cannot choose a kernel, emulator, source
directory or command.

| Input | Check |
| --- | --- |
| `budget_id` | The service provisions a private SQLite database in `/var/lib/parcela/review/budget` once. The administrator pins its UUID separately. |
| `manifest_sha256` | Verify the approved manifest, scope, repository, owner, kernel and initrd under `/opt/parcela/review`. |
| `emulator_sha256` | Pin the administrator's QEMU executable under `/opt/parcela/review/runtime`. Require the protected library and firmware directories. |
| `max_lifetime_seconds` | Between 1 and 300 seconds. The fixture uses 75. |
| `recover_after_reboot` | Optional acknowledgment for exactly one prior-boot UUID. Never infer acknowledgment from an empty process list. |

The service probes the sandbox before offering a preview. It checks
execute access, readable firmware and the KVM API from inside the launch
namespace. It has no repository input during this check. Missing runtime
or image prerequisites leave only the inbox available. A valid pinned
budget can still be maintained while launch is disabled. Restore the
prerequisites and restart the review service before trying again.

The job keeps private devices, drops capabilities and binds only the
additional KVM device. Bubblewrap needs a route socket to configure its
own loopback. Its read-only mounts use `openat2`, which the
[systemd mode filter](https://man7.org/linux/man-pages/man5/systemd.exec.5.html)
blocks even on a read. Only this job omits that filter and marks its
writable directories non-executable. The service account cannot write
host namespace limits. Bubblewrap can lower the limit inside the child
user namespace. The emulator has no procfs mount. The controller observes
the launcher and emulator from outside.

One launch has a 1 GiB guest and one virtual CPU. The service verifies
that systemd started it in `system.slice/parcela-review.service`. It reads
the effective cgroup v2 limits before offering execution, during admission
and while running. The whole job has a ceiling of 2,304 MiB, two CPUs
and 128 tasks with no swap. A missing or weaker limit disables launch.
If verification fails while the service is running, the controller
shuts down previews. The installed check masks `cpu.max` only inside the
service and verifies that a restart leaves the inbox usable.

On policy removal the VM unit signals the controller first. It withdraws
the preview, closes streams, verifies guest exit and records completion.
The unit has a 20-second stop timeout and systemd can terminate remaining
processes in the cgroup. An interrupted cleanup cannot release the slot
without verified evidence. A controller crash keeps the slot occupied.
An exact acknowledgment on a later boot reconciles the audit without
reopening the app. See
[capacity and recovery](native-review-budget.md) for the decision rules.

The [browser race](../scripts/live/native-review-browsers.py) runs Chromium
as `observer` and Brave as `bob` with private profiles. Each uses a
different fixture peer and a different approved GitHub user for PR 42.
Both see a free slot and confirm the same revision. The provider holds
both identity checks until the driver sees both confirmations in flight
and an empty budget. It then pauses the first source read so the driver
can match the single reservation to the winning browser's operation
and reviewer while the other browser sees **Guest slot busy**.

The driver checks one contents token, one head read, one audited emulator
and one working preview. The second reviewer cannot open its URL. After
Stop closes the streams and both process handles signal exit, the second
reviewer checks approval again and confirms a fresh operation on a new
origin. This exercises two Linux browser accounts against a single
installation with Alice as the configured owner. The dedicated review
account runs the service. Multi-owner installations and live GitHub or
tailnet identities remain outside this check.

At `6765aebe9d05` the installed Linux debug fixture measured the
review service cgroup across both requests. The first trial intentionally
held the simulated provider while the two reviewers contended for a slot.
The second started after the first guest exited. Readiness here means the
browser verified the page. Each peak covers its own launch through teardown.

| Trial | Time to page | CPU seconds to page / stop | Peak memory | MiB before / ready / stopped | Tasks before / ready / stopped |
| --- | ---: | ---: | ---: | ---: | ---: |
| Contention with hold | 11.668 s | 10.602 / 10.676 | 998.3 MiB | 7.9 / 997.9 / 8.8 | 12 / 18 / 11 |
| Fresh retry | 10.642 s | 9.599 / 9.668 | 998.8 MiB | 8.8 / 998.5 / 9.1 | 11 / 18 / 11 |

Both trials went from one process to five and back to the original
controller. No CPU period was throttled. Neither trial hit the task or
memory limits or triggered an out-of-memory event. The measurements
exclude the edge, browsers and host overhead. Two runs of a small offline
fixture cannot predict capacity for a real repository.

Keep B10–B12 and N10 open for actual private DNS and device coverage,
independent GitHub approval, browser consent, representative resource
measurements and physical reboot and suspend. Optional GitHub Checks
writes are disabled. See the [evidence ledger](native-ingress-evidence.md)
for the tested revisions.

### Installed suspend check

Reuse the signed packages from the installed VM check. This mode boots
one networkless installation and suspends only that outer VM. The host
driver accepts two ACPI S3 cycles over a private QMP pipe. Each wake
requires a matching suspend event. The guest compares the Linux boot and
monotonic clocks to measure time spent asleep.

```sh
scripts/check-native-device-vm --review-vm --suspend "$BOOTSTRAP" "$PYTHON" "$OPENSSL" \
  "$SUDO_PACKAGE" "$BUBBLEWRAP" "${QEMU_PACKAGES[@]}"
```

- Chromium opens the approved fixture and keeps a WebSocket and event
  stream active. A 23-second sleep exceeds the 20-second reviewer lease
  while the 75-second guest budget still has time left. The five-second
  edge lease and 12-second DNS and TLS coverage also expire. This checks
  the combined withdrawal path.
- Brave opens a fresh guest. The test pauses the review controller and
  sleeps for 78 seconds. Both streams must close and both recorded
  processes must exit while the controller remains paused. The slot must
  remain occupied until the controller resumes and confirms cleanup.

At `6765aebe9d05` the guest measured 23.035 seconds asleep in Chromium
and 78.082 seconds in Brave. After wake both open streams closed within
14 ms and 12 ms respectively. The watchdog stopped the paused controller’s
guest and the durable slot remained occupied until cleanup was confirmed.

Each cycle requires denial of a fetch from the original tab immediately
after wake and again after the trusted site recovers. The driver checks
both process handles and the durable outcome. B10–B12 and N10 still need
physical suspend, a real private device, independently approved source
and consented browsers. The provider and network identities here are
synthetic.
