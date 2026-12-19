# Review capacity and interruption handling

**B12 · Gate E stays closed.** The [review budget](../src/review/budget.rs)
supports one launch at a time in the isolated Linux x86-64 prototype. Neither
CLI enables PR execution. [Review authorization and VM isolation](native-ingress-contract.md#one-execution-path-for-pull-requests)
remain independent release requirements.

## One slot across accounts

The trusted review service owns one private directory per installation.
Provision its database once under the service identity in an existing mode
0700 directory with protected ancestors. Use the same directory for every
account. No project, request or account agent supplies that path. Normal
startup opens the existing mode 0600 database. Missing, replaced or unsafe
state requires investigation. Never recreate it to clear a busy result.

The controller calls `reserve` at confirmation before allocating a preview
name, transferring source or creating a guest. The caller verifies the
decision and binds the one-use operation to the launch UUID. The budget
checks the record's shape. It cannot authenticate GitHub or the reviewer.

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
cannot stop a process or attest to a completed stream drain.

## Recovery and retention

Inspect the pending run on restart. Never reconnect or resume it. Close
admission and drain its streams before explicit reconciliation for that
exact UUID. This implementation assumes scratch lives entirely inside the
disposable guest and sandbox. Persistent scratch would need separate proof
of deletion before release.

On the same boot the prior controller must be gone. A reserved launch never
crossed the spawn boundary. A running or drained launch also requires both
recorded processes to be gone. Starting or launched means an unrecorded
emulator may exist. Keep the slot occupied until a later boot is proven.
Every recorded identity must have a distinct PID, a valid birth time and the
same boot UUID. Reconciliation never signals a PID. Even after a reboot the
controller must explicitly reconcile the old run.

The private audit stores the approval, run and account UUIDs, immutable
repository and actor IDs, PR number, exact head and base Git IDs, trusted
manifest SHA-256, process identities, deadlines, phase, outcome and completion
time. Keep credentials, source, headers, URLs, query strings and logs out of
this file. Remove completed records after seven days using wall time on
startup, reservation, completion and service maintenance. An idle service
must invoke `prune` periodically. Pending records never expire.

## Reproduce

```sh
cargo test --offline --locked --features native --lib -- review::budget process::
```

These tests use temporary private directories, distinct synthetic account
IDs and real short-lived processes under one OS user. Two independent
connections race for one slot. Child harnesses exit without unwinding after
reservation, before spawn, after child registration, while running, after
drain, after guest exit, during an uncommitted SQLite update and after
completion. The old-boot check uses simulated boot evidence.

Still required for release are two real accounts and the actual service,
a consented private repository, real browsers, sandbox destruction under
service failure, suspend and physical reboot. Keep the ceiling at one until
representative measurements cover startup, peak memory, disk usage and
post-destruction usage. Optional GitHub check reporting remains disabled.

## Real guest cancellation and recovery

Run [the KVM browser fixture](native-review-channel.md) with both Chromium
and Brave on Linux. The private budget directory survives all ten
[authorization and guest cases](native-review-authority.md#browser-authorization-and-guest-together).
Only explicit provisioning creates the database.

In the earlier three-case run on 19 December 2026, both browsers completed
all three launches. A second
process using a distinct synthetic account was refused during boot and
while the preview was active. An early cancellation released the slot
without issuing a ticket. The second controller was then killed while a
WebSocket and an event stream were live. Both streams closed, the TLS
listener refused connections and the recovery process checked the exact
dead controller, launcher and QEMU identities before releasing the slot.
The third launch went through orderly Stop, stream drain and verified
guest exit in 148 ms with Chromium and 147 ms with Brave.

These are real guest and process exits on one Linux boot. Both controllers
use the same unprivileged UID. This exercise does not cover a production
image, a live GitHub authorization, host power loss or separate OS users.
