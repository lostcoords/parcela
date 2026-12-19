# Linux listener admission

[PARC-105](https://vostro.lostcoords.com/i/lostcoords/PARC-105) covers the direct TCP check in [B6](native-ingress-contract.md#process-data-and-recovery). The account agent can use `process::VerifiedListener` without running `lsof` or `ps`. The v0.14 path retains its existing listener policy.

## Agent contract

1. Save the identity of the process group leader at spawn. Use that identity to pin **each** declared port before readiness. `None` means no listener exists yet. An error means ownership or binding could not be established. Never use the port to choose which process to signal.
2. Call `connect()` for app traffic. It returns a Tokio TCP stream only after acceptance by the verified service. The caller supplies no destination. Synchronous readiness calls `verify_connected()` on the exact stream before writing a request.
3. Revalidate before renewal. On loss of evidence, close admission and cancel that publication. A changed socket needs new verification, readiness and a higher publication revision. Stop a misconfigured service through its supervisor using the recorded process identity. Leave a conflicting process alone.

## Native process graph

`environment::native::plan` uses the same dependency and hook graph as the released supervisor. The account owner passes a private runtime named by the workspace UUID, the exact endpoint reservations, the named port leases and any candidate origins. The HTTP process receives its own `PORT`, `PARCELA_URL` and `PARCELA_HOSTNAME`. The `PARCELA_SERVICE_<NAME>_*` variables always refer to actual reservations. `PARCELA_CANDIDATE_ORIGINS` and `PARCELA_CANDIDATE_HOSTS` are comma-separated lists for that service. Neither grants network access.

Each command, including probes and stop commands, starts with a private home, temporary directory and cache, a default `PATH` of `/usr/local/bin:/usr/bin:/bin`, and the project’s declared variables. Set a project-specific `PATH` in `env` or run a tool through the declared command. No version manager or login script runs automatically. The native launcher requires Linux support for [close_range with CLOSE_RANGE_CLOEXEC](https://man7.org/linux/man-pages/man2/close_range.2.html) and leaves descriptors above stderr closed at exec.

HTTP readiness requires a 2xx response through a verified connection. A successful check records the group identity and socket cookies. The agent compares that record with a fresh pin before publication. A service restart loses the old record. A named TCP port can be unused, but an actual listener must belong to a supervised group. Native Compose, wildcard service names and project sharing settings are refused before launching hooks.

## Native launch and recovery

Each service, hook, exec health check and stop command has an unprivileged Linux session leader. Parcela starts this small copy of itself with an empty environment, a private Unix socket on stdin and `no_new_privs`. It installs signal handlers and becomes a child subreaper before acknowledging startup. The owner must durably save the complete `Supervisor::children()` from every `tick` callback, including while stopping. Only then does the owner send the script and environment. Losing the owner before that send closes the socket. An incomplete message cannot launch a command.

The leader runs `/bin/sh -c` with null stdin. It forwards termination to its session’s original process group. After command exit or forced shutdown, it kills and reaps remaining direct children until the kernel reports none left. This also catches background jobs and descendants that started new sessions. A stop command interrupted by owner failure can finish, but an unknown outcome is reported to the successor and never triggers an automatic replay.

If the checkout is missing or replaced, withdraw routes first and use `environment::native::rescue` with the private child record. This path runs no project commands. Before signalling the leader through a pidfd it checks the registered PID, birth, boot, session, account and random launch identifier. Preserve reservations if cleanup cannot be verified. For a retryable service that loses its ready socket, the owner withdraws the proof immediately and waits up to one second for exit. It refuses a replacement socket from the old process.

Native supervision assumes trusted developer code. A hostile same-account process can kill its own subreaper. The session does not provide a sandbox. Use isolated guests to run untrusted code.

## Evidence required on Linux

The agent pins the leader by PID, birth time, boot ID and [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html). A [socket diagnostic](https://man7.org/linux/man-pages/man7/sock_diag.7.html) dump includes both TCP families on the requested port. Each must have at most one exact loopback socket. IPv4 wins if both are present. A wildcard, a second socket in one family, a changed socket cookie, another UID or incomplete inspection prevents admission.

For supervision and recovery on Linux, `process::tree` reads kernel parent records directly from procfs. It rechecks the saved root identities around two snapshots to guard against PID reuse. The released Linux listener inspection still uses `lsof`.

The agent matches socket inodes to [file descriptors](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) held by the supervised group and follows parent relationships back to the live leader. After connect, the client's kernel socket cookie must match the TCP record. The reverse tuple must resolve to the actual accepted socket in the verified group. An accepted descriptor moving between workers can be observed again for that same socket. The agent never retries application writes.

This path requires Linux with pidfd support, TCP socket diagnostics and readable procfs process, task and descriptor information. A server that defers accept until it receives bytes, or that does not accept within 500 ms, can be refused. Container port forwarders outside the supervised group require separate evidence. The macOS adapter remains unavailable. A native command can bind other sockets or transfer descriptors. These checks cannot confine host code.

## Reproduce

```sh
cargo test --locked --lib process::
cargo test --locked --test native_listener --test native_supervisor
scripts/check-native-listener
```

The Linux script runs the three explicitly isolated listener cases and the full native supervisor suite. It requires Node, Python 3, Linux user and network namespaces, subordinate UID and GID ranges, util-linux and iproute2. The script uses a private loopback network and temporary filesystem. It checks the named tests actually ran. The test processes receive an empty executable search path.

On 19 December 2026, Linux x86-64 kernel 7.2.11 with Rust 1.95 passed the nine regular socket tests plus all three isolated cases. Two concurrent unprivileged namespace users (1001 and 1002) each verified their own two-process tree, reached their service and rejected the other's port, including a conflict across IPv4 and IPv6. A separate case rejected `0.0.0.0`, `[::]` and a wildcard added beside a previously verified IPv6 listener.

An initial Node 26.8.2 cluster run falsely refused 30 of 1,020 connections as the primary process handed a descriptor to a worker. Checking that same socket again within the supervised group resolved the race. The isolated regression test reached both workers. Four runs each passed 20 warmups and 1,000 fresh HTTP connections. The debug client's p95 time to obtain a verified connection ranged from 0.851 to 3.265 ms. Its descriptor count remained at eight. This measures the agent operation alone. It does not measure end-to-end ingress latency, prove installed account isolation or cover service shutdown and publication withdrawal.

The supervisor suite ran all fourteen cases inside a separate Linux namespace under mapped UID 1001. Tests covered refusal before hooks, 503 then 204, same-PID socket replacement, a new process after an exit, stale hook records, inherited credentials and descriptor isolation, changed working directories, HTTP wildcard rejection and a wildcard added beside a live named port. A failed registration of any of the four command types prevented execution. Abrupt owner death before authorization, during service execution, during an exec probe and during stop exercised recovery, including replacement of the checkout. The session leader cleaned up background processes and a detached session. A forged registration with an unrelated process’s genuine birth identity was rejected. This verifies local process behavior. The machine must independently hold all port reservations before setup, and the owner must withdraw publications and drive shutdown on a failed check.
