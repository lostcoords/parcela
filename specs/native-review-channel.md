# Private review channel prototype

**PARC-107 · B11 · Gate E stays closed.** This check exercises one
[edge backend](../src/ingress/backend.rs) and one synthetic app per disposable
KVM guest. Neither CLI starts it. The channel check uses synthetic consent
and [verified source](native-review-source.md). The browser check also
exercises real HTTPS, explicit consent and private admission. The
[review contract](native-ingress-contract.md#one-execution-path-for-pull-requests)
still applies to any deployment.

## What crosses the boundary

The trusted test driver creates a Unix socket pair and passes one end as
QEMU's virtio-serial character device. It checks the emulator executable,
parent process tree, private network namespace and empty TCP tables before
returning a backend. Only the broker opens streams. No message can request
a destination, file, command or additional service.

The trusted launcher extracts the approved files into empty scratch and
starts the offline Python recipe under the foreground supervisor as guest
UID 1501. The bridge pins the supervisor's process identity
and checks each accepted TCP connection with `VerifiedListener`. The one
permitted address is guest `127.0.0.1:32500`. The guest has loopback only.
Treat the image, bridge and application as untrusted after boot.

1. The guest writes the version preface `PRVW0001`. The broker sends the
   launch UUID and a fresh session UUID. The guest must echo both within the
   20-second channel timeout. The driver also enforces the shorter remaining
   approval window from the start of the boot check. A slow boot never
   grants a fresh timeout. These identifiers detect stale traffic.
   Ownership comes from the private socket pair and verified launch.
2. Each frame has a 16-byte session ID, a nonzero 32-bit stream ID, one
   opcode byte and a 16-bit length in network byte order. Only DATA carries
   a body, from 1 through 8192 bytes. Check the header before allocating it.
3. OPEN and READY establish a stream. IDs increase without reuse. Each
   direction permits one DATA chunk until its ACK after a complete local
   write. A round-robin poll advances ready streams independently. Each
   edge stream has an 8 KiB buffer in each direction. The serial reader
   admits at most 64 queued frames. At 16 opening, active or closing
   streams, additional requests fail immediately.
4. FIN half-closes one direction. A guest-side I/O error sends RESET.
   Dropping an edge stream sends CLOSE even under backpressure. Keep the
   stream ID until CLOSED accounts for responses already in flight. Reject
   reuse, stale sessions, excess credit, invalid lengths, unsolicited
   controls or data after FIN by terminating the channel. Partial frames,
   serial writes, opens and closing handshakes have three-second deadlines.
5. Broker withdrawal stops new opens immediately and invalidates buffered
   bytes. The owner waits for closure, destroys the private PID namespace,
   reaps the launcher and verifies that the recorded QEMU identity is gone.

### Stream failures and connection verification

Each OPEN reserves a stream before the guest checks the accepted TCP
socket. Up to 16 checks can proceed independently under the listener's
two-second deadline. Other streams can exchange data, ACKs and cancellation
while a check waits. CLOSE during verification gets an immediate CLOSED.
The check still counts against the separate verification limit until it
finishes. The guest discards a late socket and never sends a late READY.

A failed check or exhausted verification limit returns RESET before READY.
A later RESET can interrupt a response. The broker reports
`ConnectionReset` to that stream, including a pending read, and retains
its slot until CLOSED. Only FIN signals a clean half-close. Sibling streams
stay open.

## Reproduce on a disposable Linux x86-64 host

Use a non-root account with KVM access, Bubblewrap with user namespaces,
QEMU with seccomp, the matching Arch kernel and modules including
`qemu_fw_cfg` support, the Arch keyring and locally available signed archives
with adjacent `.sig` files. The
check builds the two trusted examples offline. It needs no installation,
machine trust change, checkout inside the guest or network access.

```sh
cargo test --offline --locked --features native --lib -- review::channel
scripts/check-native-review-channel-vm "$ARCH_BOOTSTRAP" "$PYTHON_PACKAGE" "$OPENSSL_PACKAGE"
```

The [image script](../scripts/live/native-review-channel-image.sh) verifies
the three package signatures, then stages the launcher, runtime and kernel
modules. The [test driver](../examples/native_review/vm.rs) reserves a
[durable slot](native-review-budget.md), checks the boot files against the
local manifest and seals the kernel, initrd and selected source separately.
It supplies the [source bytes via QEMU firmware](native-review-source.md#executing-the-offline-fixture)
after rechecking authorization. QEMU runs inside Bubblewrap with one vCPU,
1 GiB of RAM, a 3 GiB address space limit and a 60-second watchdog using
the boot clock.
No host directory, disk, NIC or host port is passed to the VM. All guest
writes disappear with its RAM. The driver accepts neither an external
repository nor a project command.

## Evidence and limits

The 13 channel tests use local socket pairs and the same Rust broker as
the VM check. They exercise boot and frame deadlines, wrong identities,
invalid frames, excess credit, stale IDs, half-close, RESET, unread data
and peer loss. Controlled guest checks hold verification open to test
concurrent traffic, cancellation, late results and the independent limit.

On 2026-12-19 the debug fixture passed all nine live checks across four
boots on Linux 7.2.11 x86-64, KVM, QEMU 11.1.4, Rust 1.95.0 and Python
3.14.8. These are single-run observations.

| Exercise | Observed result |
| --- | --- |
| Approval and transfer | PR 42 ran the exact Python source and binary seed under UID 1501. Scratch was initially empty. |
| Capacity and release | Sixteen streams opened. The next was refused. Cancellation allowed reuse. |
| Concurrent assets | Eight requests crossed a barrier while SSE stayed live and the 8 MiB download stalled. |
| Client cancellation | The guest app recorded the SSE disconnect after 119 ms. |
| Request and response | A 256 KiB POST echoed byte-for-byte after a half-close and retained the escaped query. |
| Upgrade and withdrawal | A masked WebSocket echo passed. Withdrawal through verified QEMU exit took 173 ms. |
| Fresh VM and peer loss | PR 43 ran different source with no file, SQLite row or environment marker from PR 42. Losing QEMU closed an active stream and rejected new opens. |
| Protocol failure | A third guest reflected OPEN. The broker rejected it and closed the channel while QEMU was still alive. |
| Wrong digest | The fourth launcher rejected a deliberately flipped digest, validated the unchanged bytes with that bit restored and verified empty scratch. Timeout, parser failure or early exit fails the test. |

The channel check uses offline provider responses and programmatic
consent to a known fixture. Direct HTTP, SSE and a WebSocket echo go
through the raw backend. The slot must be empty again after the final
guest. The driver runs as the non-root test operator with a local image
digest. A dedicated broker identity, independently approved images and
source, live GitHub approval and cross-account tests are still required.

## Direct browser handoff in a disposable guest

A separate Linux x86-64 fixture runs a synthetic controller at
`review.localhost` and a random, single-use launch name on another HTTPS
origin. It uses a private test CA in temporary NSS profiles. It never
reads a repository, SSH identity, provider token or a developer browser.
The two origins use high loopback ports. An external route is unavailable.

Run the same signed image inputs described above with
`scripts/check-native-review-browser-vm` after installing the
`tests/fixtures/hmr` dependencies. Set `PARCELA_CHROMIUM_EXECUTABLE` to the
Linux browser executable to test. The stage, keys, profiles and writable
guest state are disposable.

1. Sign in through the [offline reviewer flow](native-review-authority.md#browser-authorization-and-guest-together)
   and inspect the exact revision on the trusted site. Explicit consent opens
   a separate progress tab. A second check after sealing the boot files
   and exact source must still approve boot. A positive post-boot check
   lets the controller receive a single-use ticket over a private pipe
   and send it in one form POST with [strict-origin referrer policy](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Referrer-Policy).
2. The preview edge checks the exact origin, authenticated transport peer,
   cross-site top-level navigation, body and deadline. It consumes the
   ticket once under a lock. No exchange data goes to the guest. A minimal
   no-store bootstrap sets a host-only browser cookie and navigates to
   `/`. The tab has no opener and receives no review path or controls.
3. The guest serves its own assets and paths. An accepted verification is
   good for at most 20 seconds from the start of that check. The ordinary
   heartbeat cannot extend it. Tickets expire within 60 seconds. The
   approval policy caps a launch at five minutes. The fixture configures
   and displays a stricter 60-second watchdog from the boot approval check.
   These cases exercise the earlier approval deadline. They do not measure
   the watchdog in isolation. Withdrawal drains streams before destruction.

On 19 December 2026 Chromium 155 and Brave 1.98.60 confirmed the
cross-site POST, root HTML, JavaScript, API, escaped query, login redirect,
host-only session cookie, deep reload, WebSocket and SSE on Linux. The
browser checked the exact revisions, script digest and binary seed against
the fixture. A second clean profile could not open the copied URL.
Unauthenticated navigation receives a plain-text denial.

The [browser cases and timings](native-review-authority.md#browser-authorization-and-guest-together)
cover session checks, real elapsed expiry and a
[controller crash](native-review-budget.md#real-guest-cancellation-and-recovery).
The provider and peer are simulated. No private GitHub repository, actual
Mac, tailnet, operator DNS or production image was involved. Browser scripts
can retain delivered data after the guest ends. Keep B10–B12 and N10 open.

### Cancellation during startup

The same Stop control works while the inputs are sealed, during the final
approval check, while joining the worker, during verified emulator startup
and after streaming begins. The driver polls Stop until the worker returns,
checks the decision again before spawn and checks the absolute boot clock
in the child before exec. Polling continues through identity discovery
and attachment. An outstanding registration must finish even after Stop,
so that cleanup can prove which emulator exited.

Two test pauses, after sealing and after provider approval, verify that
the unstarted slot stays reserved. Another process cannot take or reconcile
the slot. Stop revokes the decision, drops all inputs and cancels the
reservation. Waiting for the full approval window must cancel it too.
The delayed-attachment test starts an emulator with two seconds remaining.
That guest waits three seconds before sending its preface. The driver must
close the pending channel at the original deadline and verify guest exit
without issuing any ticket. A different browser session cannot stop a
running guest.
