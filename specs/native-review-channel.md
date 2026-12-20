# Private review VM broker and channel

**PARC-107 · B11 and B12 · Gate E stays closed.** The fixtures exercise one
[edge backend](../src/ingress/backend.rs) and one synthetic app per disposable
KVM guest. Neither CLI starts it. The channel check uses synthetic consent
and [verified source](native-review-source.md). The browser check also
exercises real HTTPS, explicit consent and private admission. The
[review contract](native-ingress-contract.md#one-execution-path-for-pull-requests)
still applies to any deployment.

The `static-site-v1` recipe accepts an operator-selected public tree
with an `index.html`. The [source guide](native-review-source.md#executing-the-offline-fixture)
lists the supported assets. The channel check fetches the exact HTML,
JavaScript module, stylesheet and nested image in synthetic PR 44 using
GET and HEAD. The query never selects a file. Directory names, malformed
aliases and unlisted paths return 404. A missing index fails before any
scratch writes. The private test repository’s single HTML file fits the
same recipe. No private PR source enters this test.

## Broker contract

The [sandbox library](../src/review/sandbox.rs) runs on Linux x86-64 with
the native feature. An administrator must provide the dedicated unprivileged
service account, a protected runtime and an independent SHA-256 pin for QEMU.
Never accept these from a project, browser, account agent or PR. Keep the
host OS, Bubblewrap, Python, libraries and firmware under trusted package
management. A digest for the emulator does not authenticate its dependencies.

1. Open [`Runtime`](../src/review/sandbox/runtime.rs) with the service
   UID, an absolute installation prefix, the executable pin and a positive
   lifetime of at most five minutes. The real, effective, saved and filesystem
   UIDs must all match the configured non-root identity. The service must
   have no permitted, effective or ambient capabilities. The runtime pins
   `bin/qemu-system-x86_64` (at most 128 MiB), `lib` and `share/qemu`
   under that prefix. Symlinks and unprotected components fail closed.
   Keep these files and their contents immutable while serving reviews.
2. After confirmation, reserve the [machine slot](native-review-budget.md).
   Give `Runtime::start_until` the exact launch, reservation, blocking
   preparation function, cancellation signal and registration callback.
   The worker follows the [source protocol](native-review-source.md#broker-sequence).
   It must honor revocation and return the sealed `Boot` from
   `Authorized::start`. The runtime binds the database inode and run across
   that handoff. It checks the durable start record, revision, manifest,
   session and peer again before spawn. The registration callback means
   the process identities are on record. It grants no access.
3. Call `Guest::recheck` with the authority, authenticated peer and pinned
   inputs before handing `Guest::channel` to the edge. Repeat before every
   renewal. Cap the edge lease at `Guest::valid_until` and monitor Stop,
   logout, approval and peer loss throughout. A separate task closes the
   channel, including copies held by the edge, when either the login or the
   decision is revoked or the approval expires. Logout, peer expiry and
   service shutdown can end a login without changing the review decision.
   The private watchdog limits the VM even if the broker stalls.
4. Revoke the decision, withdraw the edge route, await stream drain, then
   call `Guest::stop`. This consumes the handle, so even a failed audit
   invokes the process guard. The library closes and drains its channel,
   records the drain, reaps its own child and checks both recorded identities
   before completing the slot. A failed startup before the durable start cancels
   the reservation. An interruption after that boundary, a dropped guest
   or uncertain cleanup leaves the slot occupied for explicit recovery.

## What crosses the boundary

The [broker](../src/review/sandbox/command.rs) creates a Unix socket pair
and passes one end on stdin as QEMU's virtio-serial character device.
The child starts with fixed PATH and HOME values and no other inherited
environment. Only the socket, null output, three sealed inputs and three
runtime handles cross exec. The child sets no-new-privileges.
Bubblewrap mounts the pinned emulator, libraries and firmware read-only.
The sandbox has a new session, private namespaces, KVM and a 32 MiB
temporary directory. No host path or socket is exposed to guest code.

[Process verification](../src/review/sandbox/process.rs) checks the
launcher, emulator identity, live ancestry, private socket inode, network,
PID, mount and user namespaces and empty TCP tables. After attachment it
also checks QEMU's UID, capabilities, seccomp and no-new-privileges state.
Only the broker opens streams. No message can request a destination, file,
command or additional service.

The fixture guest launcher extracts the approved files into empty scratch and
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

Use a non-root account with KVM access, Bubblewrap with `--ro-bind-fd`
and user namespaces, QEMU with seccomp, Python with `pidfd_open` and the
matching Arch kernel and modules including `qemu_fw_cfg`. The host must
support `close_range` with `CLOSE_RANGE_CLOEXEC`, the
[required memfd seals](native-review-source.md#descriptor-format-and-isolation)
and trusted procfs. Supply the Arch keyring and local signed archives with
adjacent `.sig` files. The check builds the two trusted examples offline.
It needs no installation, machine trust change, checkout inside the guest
or network access.

```sh
cargo test --offline --locked --features native --lib -- review::channel review::sandbox review::budget
scripts/check-native-review-channel-vm "$ARCH_BOOTSTRAP" "$PYTHON_PACKAGE" "$OPENSSL_PACKAGE"
```

The [image script](../scripts/live/native-review-channel-image.sh) copies
the native driver and guest launcher into the private staging directory so
another Cargo build cannot replace a running test's binaries. It verifies
the three package signatures before extracting the guest runtime and
adding kernel modules. The [test driver](../examples/native_review/vm.rs)
uses the operator's non-root test UID, local emulator digest and a
separately hashed test manifest. It calls the same runtime as a broker after reserving
a [durable slot](native-review-budget.md). The worker seals the kernel,
initrd and selected source separately before rechecking authorization.
QEMU supplies the [source bytes via firmware](native-review-source.md#executing-the-offline-fixture)
and the approved recipe ID and digest via the kernel command line.
QEMU runs inside Bubblewrap with one vCPU, 1 GiB of RAM, a 3 GiB
address space limit and a 60-second watchdog using the boot clock.
No host directory, disk, NIC or host port is passed to the VM. All guest
writes disappear with its RAM. The driver accepts neither an external
repository nor a project command.

## Evidence and limits

The sandbox tests cover the runtime pin, process identity policy, unsafe
paths, changed files, descriptor allowlist, expired boot and channel clocks.
The 13 channel tests use local socket pairs and the same Rust broker as
the VM check. They exercise boot and frame deadlines, wrong identities,
invalid frames, excess credit, stale IDs, half-close, RESET, unread data
and peer loss. Controlled guest checks hold verification open to test
concurrent traffic, cancellation, late results and the independent limit.

On 2026-12-20 the debug fixture passed all ten live checks across four
boots on Linux 7.2.11 x86-64, KVM, QEMU 11.1.4, Rust 1.95.0 and Python
3.14.8. These are single-run observations.

| Exercise | Observed result |
| --- | --- |
| Approval and transfer | PR 42 ran the exact Python source and binary seed under UID 1501. Scratch was initially empty. |
| Capacity and release | Sixteen streams opened. The next was refused. Cancellation allowed reuse. |
| Concurrent assets | Eight requests crossed a barrier while SSE stayed live and the 8 MiB download stalled. |
| Client cancellation | The guest app recorded the SSE disconnect after 121 ms. |
| Request and response | A 256 KiB POST echoed byte-for-byte after a half-close and retained the escaped query. |
| Upgrade and withdrawal | A masked WebSocket echo passed. Withdrawal through verified QEMU exit took 100 ms. |
| Fresh VM and peer loss | PR 43 ran different source with no file, SQLite row or environment marker from PR 42. Losing QEMU closed an active stream and rejected new opens. |
| Protocol failure | A third guest reflected OPEN. The broker rejected it and closed the channel while QEMU was still alive. |
| Wrong digest | The fourth launcher rejected a deliberately flipped digest, validated the unchanged bytes with that bit restored and verified empty scratch. Timeout, parser failure or early exit fails the test. |
| Login loss | Revoking only the login closed the retained backend and its active stream while QEMU was still alive. |

The fourth guest also tests login loss. The driver retains the open
diagnostic stream and a channel handle, then drops the authority. This
ends the login while the decision remains unrevoked and QEMU stays alive.
Before the fix the channel stayed open past the two-second test deadline.
With the login monitor it closed within that deadline, the stream failed
and new opens were refused before the driver called Stop. No controller
poll, recheck or explicit withdrawal participated.

The normal and negative checks use separate pinned fixture recipes.
Only the guest test launcher flips a bit of the supplied digest, then
requires rejection and verifies the original digest against the same bytes.
It may return the fixed rejection marker on a normal broker-initiated stream
only after checking empty scratch. No application runs in that case.
The production launcher has no fault switch, diagnostic handshake or
caller-supplied command line.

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

On 20 December 2026 Chromium 155 and Brave 1.98.60 each passed all 14
cases on Linux, including cross-site POST, root HTML, JavaScript, API,
escaped query, login redirect, host-only session cookie, deep reload,
WebSocket and SSE. Each browser checked the exact revisions, script digest
and binary seed against the fixture. A second clean profile could not open
the copied URL. Unauthenticated navigation receives a plain-text denial.

The [browser cases and timings](native-review-authority.md#browser-authorization-and-guest-together)
cover session checks, real elapsed expiry and a
[controller crash](native-review-budget.md#real-guest-cancellation-and-recovery).
The provider and peer are simulated. No private GitHub repository, actual
Mac, tailnet, operator DNS or production image was involved. Browser scripts
can retain delivered data after the guest ends. Keep B10–B12 and N10 open.

### Static sites with multiple assets

At `99b7bcae` the channel check verified GET and HEAD against the approved
HTML, JavaScript module, stylesheet and nested image. Chromium and Brave
on Linux each passed all 15 browser cases, including rendering the four
files together from synthetic PR 44. On Stop, the guest exited and the
slot became available in 180 ms and 179 ms respectively. The tests used
local certificates, synthetic approval and an isolated guest. They did
not exercise a GitHub reviewer or a public certificate.

### Vite hot updates inside the guest

Run the optional browser workload on Linux x86-64 after seeding the npm
cache with `npm ci --ignore-scripts` in `tests/fixtures/hmr`. It needs the
same signed package inputs as the Python exercise, plus the system Node
runtime. The image builder installs the locked Vite dependencies offline
and excludes Playwright from the guest.

```sh
for browser in /usr/bin/chromium /opt/brave-bin/brave; do
  PARCELA_CHROMIUM_EXECUTABLE="$browser" scripts/check-native-review-browser-vm \
    --hmr "$ARCH_BOOTSTRAP" "$PYTHON_PACKAGE" "$OPENSSL_PACKAGE"
done
```

Synthetic PR 46 supplies `web/index.html` and `web/main.js` through the
ordinary verified source transfer. The [guest server](../scripts/live/native-review-vite.mjs)
runs as UID 1501. Each same-origin POST advances a fixed counter in the
guest copy of `main.js`. It accepts no path or replacement code. The
original revision and host files never change.

The first rapid sequence missed the third edit in Chromium. The test
now uses the installed worktree fixture's 120 ms spacing between saves.
It fails any missed update without retrying. With this spacing, Chromium
155 and Brave 1.98.60 each applied all 12 Vite 8.4.4 updates over one WSS
connection. Each update required both a Vite module frame and a changed
value in the original document. Stop closed the socket, reaped the VM
and released the slot in 158 and 229 ms respectively. Both runs used
local test certificates, simulated peers and synthetic approval. At
`99b7bcae` the same HMR workload passed again. Stop closed the socket,
reaped the guest and released the slot in 206 ms and 239 ms respectively.

### Cancellation during startup

The same Stop control works while the inputs are sealed, during the final
approval check, while joining the worker, during verified emulator startup
and after streaming begins. The driver polls Stop until the worker returns,
checks the decision again before spawn and checks the absolute boot clock
in the child before exec and in the private watchdog before starting QEMU.
Polling continues through identity discovery and attachment. An outstanding
registration must finish even after Stop, so that cleanup can prove which
emulator exited.

The broker watches both the login session and the individual launch.
Revoking either closes active streams and denies new ones, even while a
caller retains a channel handle and the emulator is still running.

Two test pauses, after sealing and after provider approval, verify that
the unstarted slot stays reserved. Another process cannot take or reconcile
the slot. Stop revokes the decision, drops all inputs and cancels the
reservation. Waiting for the full approval window must cancel it too.
The delayed-attachment test starts an emulator with two seconds remaining.
That guest waits three seconds before sending its preface. The driver must
close the pending channel at the original deadline and verify guest exit
without issuing any ticket. A different browser session cannot stop a
running guest.
