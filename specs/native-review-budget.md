# Review capacity and interruption handling

**B12 · Gate E stays closed.** The [review budget](../src/review/budget.rs)
supports one launch at a time in the isolated Linux x86-64 prototype. Neither
CLI enables PR execution. [Review authorization and VM isolation](native-ingress-contract.md#one-execution-path-for-pull-requests)
remain independent release requirements.

## One slot across accounts

The trusted review service owns one private directory per installation.
Provision its database once under the service identity in an existing mode
0700 directory with protected ancestors. Use the same directory for every
account. No project, request or account agent supplies that path.

`Budget::provision_pinned` creates a random UUID in the database before
publishing the mode 0600 file without overwriting existing state. Preserve
the returned UUID separately in protected installation policy. Pass that
value to the installed service. It validates the pin before acquiring
its exclusive role lock. It rechecks enrollment after acquiring the lock
and only then prunes or reconciles. A failed VM probe leaves this
maintenance path available without enabling a launch. An invalid budget
disables both launch and maintenance. Every connection checks the file
identity and requires exactly one canonical, nonzero UUID matching the pin
before reading pending work or pruning history. A different installation's
valid database fails this check even across service restarts. The pin
cannot detect rollback to an earlier copy of the same database.

Missing, replaced or unsafe state requires investigation. Never recreate
it to clear a busy result or derive a new pin from the file on disk.
The unpinned `provision` and `open` calls are for isolated fixtures.

The controller calls `reserve` at confirmation before allocating a preview
name, transferring source or creating a guest. The caller verifies the
decision and binds the one-use operation to the launch UUID. The budget
checks the record's shape and the absolute deadline taken before the
confirmation request contacted GitHub. Reserving a slot or checking
approval again cannot restart the 60-second window. The budget cannot
authenticate GitHub or the reviewer.

A SQLite write transaction commits the reservation before returning it.
A unique index permits one unfinished row. An occupied slot or a racing writer
returns busy immediately. Only the elected writer may wait up to 250 ms for
overlapping reads at commit. A later attempt requires fresh consent. Each
transition compares the run and its entire previous record. Stale handles
cannot complete a successor. Loss of a handle, a deadline or a process
never frees capacity.

| Recorded phase | Controller obligation |
| --- | --- |
| Reserved | Discard staged inputs before cancelling a failed preflight. Recheck approval before boot. |
| Starting | Commit immediately before spawn and within 60 seconds of consent. Start the five-minute guest budget here. |
| Launched | Record the live sandbox child before waiting for the [private channel](native-review-channel.md). |
| Running | Verify the QEMU executable, namespaces and channel. Record its identity and verify live ancestry before admitting traffic. |
| Drained | Close admission and await stream drain first. Destroy the guest, reap the sandbox and discard transient resources. |
| Completed | Verify both recorded processes are gone and commit the outcome. The next launch may now reserve the slot. |

The deadlines use the suspend-aware boot clock. The controller and the guest
watchdog must independently stop an expired guest. Database state alone
cannot stop a process or attest to a completed stream drain. The disposable
browser fixture sets its own stricter 60-second watchdog from the start of
the final boot approval check.

On a preparation failure, drop any staged resources and report the cause
through `Reservation::failed_start`. Certificate, bind and other failures in
the reserved phase cancel the unstarted slot. A durable start record keeps
the slot occupied even if approval lapses immediately after the write. The
error preserves the original cause and identifies the need for recovery.

## Recovery and retention

Inspect the pending run on restart. Never reconnect or resume it. Close
admission and drain its streams before explicit reconciliation for that
exact UUID. This implementation assumes scratch lives entirely inside the
disposable guest and sandbox. Persistent scratch would need separate proof
of deletion before release.

Service recovery uses `reconcile_after_reboot`. It requires a verified
change of boot for the exact pending run, even when the old controller
has exited. The completion compares the entire audit that supplied the
boot evidence. A changed run or audit leaves the slot occupied.

Explicit controller recovery with `reconcile` on the same boot requires
the prior controller to be gone. A reserved launch never crossed the spawn
boundary. A running or drained launch also requires both recorded
processes to be gone. Starting or launched means an unrecorded
emulator may exist. Keep the slot occupied until a later boot is proven.
Every recorded identity must have a distinct PID, a valid birth time and the
same boot UUID. Reconciliation never signals a PID. Even after a reboot the
controller must explicitly reconcile the old run.

The private audit stores the approval, run and account UUIDs, immutable
repository and actor IDs, PR number, exact head and base Git IDs, trusted
manifest SHA-256, process identities, deadlines, phase, outcome and completion
time. Keep credentials, source, headers, URLs, query strings and logs out of
this file. Remove completed records after seven days using wall time on
startup, reservation, completion and service maintenance. The
[controller](native-review-control.md) prunes every hour. Pending records
never expire.

Schema 3 adds the durable database UUID. Older databases are refused
without adoption or migration. The audit distinguishes a cancelled
reservation from an unconfirmed token issue or revocation. If preflight
fails while reserved, the controller can release the slot and retain the
credential warning. An unreadable database disables execution.

## Reproduce

```sh
cargo test --offline --locked --features native --lib -- review::budget process::
cargo test --offline --locked --features native --example native-review-browser
```

These tests use temporary private directories, distinct synthetic account
IDs and real short-lived processes under one OS user. They substitute a
second valid database before reopening, change the UUID in place and
check that failed validation preserves the slot and expired audit history.
Two independent connections race for one slot. Child harnesses exit
without unwinding after reservation, before spawn, after child registration,
while running, after drain, after guest exit, during an uncommitted SQLite
update and after completion. The old-boot check uses simulated boot
evidence. The browser driver tests use an invalid certificate hostname
and an occupied loopback port to check that a failed setup releases the
slot with the original error.

The [installed VM check](native-review-control.md#installed-vm-check)
uses a synthetic provider and a real systemd job. It watches both
processes through pidfds after controller loss, retains the reservation
through a guest reboot and requires acknowledgment of the exact prior run.
The test rebuilds its runtime and explicitly restarts the controller on
the second boot. It does not establish unattended launch readiness.

Release still requires independently authorized accounts, a consented
private revision, direct access from the Mac browser and verified sandbox
destruction under physical power loss and suspend. Keep the
ceiling at one until representative measurements cover startup, peak memory,
disk usage and post-destruction usage. Optional GitHub check reporting remains disabled.

## Real guest cancellation and recovery

Run [the KVM browser fixture](native-review-channel.md) with both Chromium
and Brave on Linux. The private budget directory survives all fourteen
[authorization and guest cases](native-review-authority.md#browser-authorization-and-guest-together).
Only explicit provisioning creates the database.

The browser checks a second process with a distinct synthetic account
while the launch is reserved, while the emulator starts and during active
service. Neither contention nor an attempted reconciliation releases the
slot. Stop and expiry while the worker holds approved inputs or waits
for a guest handshake must release it without issuing a ticket. Killing
the controller during a live WebSocket and event stream closes both.
Recovery verifies the exact dead controller, launcher and QEMU identities
before releasing the slot. The next guest starts with fresh private scratch.

These are real guest and process exits on one Linux boot. All controllers
use the same unprivileged UID. This exercise does not cover a production
image, a live GitHub authorization, host power loss or separate OS users.
