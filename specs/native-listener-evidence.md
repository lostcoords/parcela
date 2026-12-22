# Native listener admission

[PARC-105](https://vostro.lostcoords.com/i/lostcoords/PARC-105) covers the direct TCP check in [B6](native-ingress-contract.md#process-data-and-recovery). The account agent can use `process::VerifiedListener` without running `lsof` or `ps`. The v0.14 path retains its existing listener policy.

## Agent contract

1. Save the identity of the process group leader at spawn. Use that identity to pin **each** declared port before readiness. `None` means no listener exists yet. An error means ownership or binding could not be established. Never use the port to choose which process to signal.
2. Call `connect()` for app traffic. It returns a Tokio TCP stream only after acceptance by the verified service. The caller supplies no destination. Synchronous readiness calls `verify_connected()` on the exact stream before writing a request.
3. Revalidate before renewal. On loss of evidence, close admission and cancel that publication. A changed socket needs new verification, readiness and a higher publication revision. Stop a misconfigured service through its supervisor using the recorded process identity. Leave a conflicting process alone.

## Native process graph

`environment::native::plan` uses the same dependency and hook graph as the released supervisor. The account owner passes a private runtime named by the workspace UUID, the exact endpoint reservations, the named port leases and any candidate origins. The HTTP process receives its own `PORT`, `PARCELA_URL` and `PARCELA_HOSTNAME`. The `PARCELA_SERVICE_<NAME>_*` variables always refer to actual reservations. `PARCELA_CANDIDATE_ORIGINS` and `PARCELA_CANDIDATE_HOSTS` are comma-separated lists for that service. Neither grants network access.

Each command, including probes and stop commands, starts with a private home, temporary directory and cache, the [tool directories saved for this checkout](native-installation.md#optional-private-inputs) or `/usr/local/bin:/usr/bin:/bin`, and the project's declared variables. A private `PATH` overrides the default and any project choice. Parcela never starts a login shell. On Linux the native launcher requires support for [close_range with CLOSE_RANGE_CLOEXEC](https://man7.org/linux/man-pages/man2/close_range.2.html) and leaves descriptors above stderr closed at exec.

HTTP readiness requires a 2xx response through a verified connection. A successful check records the group identity and socket cookies or generations. The agent compares that record with a fresh pin and rechecks the command registration before publication. Open named ports also require a live registration. A service restart loses the old record. A named TCP port can be unused, but an actual listener must belong to a supervised group. Native Compose, wildcard service names and project sharing settings are refused before launching hooks.

## Native launch and recovery on Linux

Each service, hook, exec health check and stop command has an unprivileged Linux session leader. Parcela starts this small copy of itself with an empty environment, a private Unix socket on stdin and `no_new_privs`. It installs signal handlers and becomes a child subreaper before acknowledging startup. The owner must durably save the complete `Supervisor::children()` from every `tick` callback, including while stopping. It rechecks the catalog's checkout and repository identities after that write before sending the script and environment. The leader verifies its physical working directory before starting the shell. Losing the owner before that send closes the socket. An incomplete message cannot launch a command.

The leader runs `/bin/sh -c` with null stdin. It forwards termination to its session’s original process group. After command exit or forced shutdown, it kills and reaps remaining direct children until the kernel reports none left. This also catches background jobs and descendants that started new sessions. A stop command interrupted by owner failure can finish, but an unknown outcome is reported to the successor and never triggers an automatic replay.

If the checkout is missing or replaced, withdraw routes first and use `environment::native::rescue` with the private child record. This path runs no project commands. Before signalling the leader through a pidfd it checks the registered PID, birth, boot, session, account and random launch identifier. Preserve reservations if cleanup cannot be verified. For a retryable service that loses its ready socket, the owner withdraws the proof immediately and waits up to one second for exit. It refuses a replacement socket from the old process.

Native supervision assumes trusted developer code. A hostile same-account process can kill its own subreaper. The session does not provide a sandbox. Use isolated guests to run untrusted code.

## Evidence required on Linux

The agent pins the leader by PID, birth time, boot ID and [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html). A [socket diagnostic](https://man7.org/linux/man-pages/man7/sock_diag.7.html) dump includes both TCP families on the requested port. Each must have at most one exact loopback socket. IPv4 wins if both are present. A wildcard, a second socket in one family, a changed socket cookie, another UID or incomplete inspection prevents admission.

For supervision and recovery on Linux, `process::tree` reads kernel parent records directly from procfs. It rechecks the saved root identities around two snapshots to guard against PID reuse. The released Linux listener inspection still uses `lsof`.

The agent matches socket inodes to [file descriptors](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) held by the supervised group and follows parent relationships back to the live leader. After connect, the client's kernel socket cookie must match the TCP record. The reverse tuple must resolve to the actual accepted socket in the verified group. An accepted descriptor moving between workers can be observed again for that same socket. The agent never retries application writes.

This path requires Linux with pidfd support, TCP socket diagnostics and readable procfs process, task and descriptor information.

## Evidence required on macOS

The account agent reads [XNU’s TCP table](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/netinet/tcp_subr.c) through `net.inet.tcp.pcblist64`. It checks the dump format and generation, retains only the leased port and the connection under test, and requires at most one exact listener per address family. It rejects a foreign UID, duplicate listeners, wildcards, mixed address families on one socket and IPv4-mapped IPv6. An SDK-compiled adapter reads the packed kernel structures. The TCP table and [libproc](https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.c) are platform interfaces that may change. An unsupported layout, inaccessible process or inconclusive inspection prevents admission.

A burst of concurrent connects exposed a second, temporary `LISTEN` record on the same port, even when the table generation was stable. [XNU creates the incoming socket without `SO_ACCEPTCONN`](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/uipc_socket2.c) and [briefly puts it in the `LISTEN` state](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/netinet/tcp_input.c). Retry the entire snapshot on that inconsistent state or a change during the copy. Refuse the check after 16 attempts or a 125 ms retry budget. Two actual listeners sharing one address still fail immediately.

The socket generation in the table must match the generation reported by `PROC_PIDFDSOCKETINFO` for the actual descriptor. The agent checks the listener holder’s credentials, birth, group and live ancestry back to the registered leader. It repeats the table check after connecting, verifies the caller’s actual TCP descriptor and finds the reverse connection in the service group. The kernel can report an established client before the reverse entry appears. The agent waits on that same client and, once visible, that same reverse socket. The [accepted socket’s generation](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/netinet/in_pcb.c) must postdate the listener, so a new publication cannot inherit a connection accepted before a rebind. The agent writes no request bytes during inspection.

Each native command starts in a new unprivileged session with a private Unix socket on stdin. The launcher marks open descriptors above stderr close-on-exec and the command entrypoint closes inherited copies before reading the job. Before authorizing the job the owner records a random launch identifier and the session leader’s kernel audit token alongside PID, birth and boot. Recovery compares the saved token with a fresh one, checks the session, credentials and launch identifier, and uses `proc_signal_with_audittoken` for delivery. The leader reaps direct children and verifies the remaining members of its session before terminating them, including background jobs in other process groups.

**Limits.** macOS lacks the Linux subreaper and `no_new_privs` checks. Use foreground commands. A grandchild that creates a separate session and loses its parent can escape session cleanup. Such daemonization is unsupported. On either OS a server that waits for request bytes before accepting, or that does not accept within 500 ms, can be refused. Container port forwarders outside the supervised group require separate evidence. Native commands can bind other sockets or transfer descriptors. These checks cannot confine host code.

## Local keep-alive

A bodyless local GET or HEAD can reuse an exclusive HTTP/1.1 app socket
on the same downstream TLS connection and publication. A cache miss opens
a new verified connection immediately. The pool holds up to four idle
sockets per client, eight per service and 32 per account for up to three
seconds. Active requests still count against the normal stream limit.
Two sibling worktrees have different publications and idle budgets even
when both declare the same web service.

Protocol 12 gives each pooled HTTP relay an exclusive private verification
channel on its first reuse. Both sides authenticate the Unix peer against
the current session. The opening frame fixes the publication, run,
generation and relay. Each subsequent request sends only its start time
as eight big-endian bytes of monotonic nanoseconds. One request may be
outstanding at a time. The edge requires the current session proof for
each request. A failure closes the channel and discards the upstream.
Neither application bytes nor dashboard messages share this channel.

Before sending a proof the user service checks the current run, generation,
supervisor, owner lock, listener set and original accepted descriptor. Linux
also checks the reverse socket cookie. Darwin checks the descriptor’s PCB
generation. Concurrent checks for the same binding can share a listener
scan only if they join before the scan starts. Each stream still needs
its own holder check. No completed scan authorizes a later request.
On macOS overlapping probes of different ports in a process can share
the next kernel TCP table copy. Each probe parses its own records,
checks the kernel generation and inspects its own descriptors.

A renewal can use the previous handle for an unchanged checkout, owner,
lock and generation. It must match the live child, declared port and
readiness stamp. The user service revalidates the current kernel records,
descriptor holders and command before renewing. It reconstructs missing
or changed bindings individually. For a group already selected by the
run supervisor or user service, macOS takes one fresh table copy and checks
each port separately. A socket bound before a scan can begin listening
after it without a new allocation. A cached generation number would miss
that change. The native listener suite exercises this transition.

Only a completed, reusable response can return a socket to the pool.
A failed idle check discards the socket. A fresh connection must pass
full verification before sending anything. No submitted request is
replayed. Withdrawal cancels the drivers, including idle ones, and a
replacement binding cannot acquire the old pool. Dashboard, sharing,
preview and upgrade traffic use separate single-use channels.

## Reproduce

```sh
cargo test --locked --lib process::
cargo test --locked --test native_listener --test native_supervisor
scripts/check-native-listener
```

On macOS the script runs the loopback listener, command entrypoint and supervisor tests with an empty executable search path. The build needs the macOS SDK. The cluster fixture needs Node and the script resolves test artifacts with Python 3. On Linux the script runs the three explicitly isolated listener cases and the full native supervisor suite. It requires Node, Python 3, Linux user and network namespaces, subordinate UID and GID ranges, util-linux and iproute2. The script uses a private loopback network and temporary filesystem. It checks the named tests actually ran. The test processes receive an empty executable search path.

The initial Linux x86-64 run on 19 December 2026 passed nine regular socket tests plus all three isolated cases on kernel 7.2.11 with Rust 1.95. Two concurrent unprivileged namespace users (1001 and 1002) each verified their own two-process tree, reached their service and rejected the other's port, including a conflict across IPv4 and IPv6. A separate case rejected `0.0.0.0`, `[::]` and a wildcard added beside a previously verified IPv6 listener.

An initial Node 26.8.2 cluster run falsely refused 30 of 1,020 connections as the primary process handed a descriptor to a worker. Checking that same socket again within the supervised group resolved the race. The isolated regression test reached both workers. Four runs each passed 20 warmups and 1,000 fresh HTTP connections. The debug client's p95 time to obtain a verified connection ranged from 0.851 to 3.265 ms. Its descriptor count remained at eight. This measures the agent operation alone. It does not measure end-to-end ingress latency, prove installed account isolation or cover service shutdown and publication withdrawal.

The supervisor suite ran all fourteen cases inside a separate Linux namespace under mapped UID 1001. Tests covered refusal before hooks, 503 then 204, same-PID socket replacement, a new process after an exit, stale hook records, inherited credentials and descriptor isolation, changed working directories, HTTP wildcard rejection and a wildcard added beside a live named port. A failed registration of any of the four command types prevented execution. Abrupt owner death before authorization, during service execution, during an exec probe and during stop exercised recovery, including replacement of the checkout. The session leader cleaned up background processes and a detached session. A forged registration with an unrelated process’s genuine birth identity was rejected. This verifies local process behavior. The machine must independently hold all port reservations before setup, and the owner must withdraw publications and drive shutdown on a failed check.

## Gate D follow-up on 19 December 2026

B6 and the supervisor part of N4 ran against live processes. Each platform rejected a sibling that joined the supervised group, an accepted socket held only by another process, an unaccepted connection, a UDP descriptor with matching addresses and a same-process rebind with an open connection. Removing the command registration blocked reconstruction for both the HTTP listener and a named worker port. After killing the owner of a ready HTTP service, the test recovered the original binding, received a fresh 204 and rejected the saved readiness record when the same process rebound the port.

- Linux x86-64 passed 11 ordinary listener cases, the three namespace cases, the command entrypoint and all 14 supervisor cases. The updated Node 26.8.2 fixture measured 0.849 ms p95 with eight descriptors before and after.
- macOS 26.7.3 arm64 with Rust 1.95 passed 13 listener cases, the command entrypoint, two platform checks and 13 supervisor cases. A real IPv4-mapped IPv6 listener was refused. Forced cleanup covered background jobs, another process group and a direct child that had created a new session. A forged audit token could not stop the live command.
- A real `exec` retained the PID, birth time and inherited TCP listener. The kernel rejected a signal using the old audit token. The original proof failed revalidation and the fresh readiness stamp differed. Both the arm64 build and the x86-64 build under Rosetta passed all 29 cases. To reproduce the latter on a Mac with that Rust target and Rosetta already installed, run `CARGO_BUILD_TARGET=x86_64-apple-darwin scripts/check-native-listener`.
- Three consecutive arm64 runs against Node 26.5.0 each made 20 warmups, 1,000 timed HTTP connections and 64 more connections in groups of four. Both cluster workers served requests and all fixture processes and the port were gone after shutdown. The verifier held seven descriptors before and after. Debug p95 for the timed connections ranged from 11.764 to 17.717 ms. The system-wide TCP table can grow with unrelated traffic. These observations do not establish the N6 latency budget.

The Mac used one unprivileged account. Wildcard and mixed-family rejection on macOS also have synthetic record tests. No host wildcard listener was opened for these checks. Two installed accounts, a real Mac wildcard listener in a disposable network, physical Intel hardware, sleep and reboot remain unverified by this suite.

A follow-up arm64 run passed 30 cases. The extra case used a real supervised child that executed a replacement binary with its listener still open. The old ready record failed revalidation. The installer and the process inspector now share a single SDK-based reader for the Darwin TCP table. The separate record parser check and a real socket activation probe passed. A new ACL on a key without a mode change caused the issuer to refuse it.
