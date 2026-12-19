# Linux listener admission

[PARC-105](https://vostro.lostcoords.com/i/lostcoords/PARC-105) covers the direct TCP check in [B6](native-ingress-contract.md#process-data-and-recovery). The account agent can use `process::VerifiedListener` without running `lsof` or `ps`. The v0.14 path retains its existing listener policy.

## Agent contract

1. Save the identity of the process group leader at spawn. Use that identity to pin **each** declared port before readiness. `None` means no listener exists yet. An error means ownership or binding could not be established. Never use the port to choose which process to signal.
2. Call `connect()` for readiness and app traffic. It returns a Tokio TCP stream only after acceptance by the verified service. The caller supplies no destination. Avoid writing HTTP bytes to a separately opened socket.
3. Revalidate before renewal. On loss of evidence, close admission and cancel that publication. A changed socket needs new verification, readiness and a higher publication revision. Stop a misconfigured service through its supervisor using the recorded process identity. Leave a conflicting process alone.

## Evidence required on Linux

The agent pins the leader by PID, birth time, boot ID and [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html). A [socket diagnostic](https://man7.org/linux/man-pages/man7/sock_diag.7.html) dump includes both TCP families on the requested port. Each must have at most one exact loopback socket. IPv4 wins if both are present. A wildcard, a second socket in one family, a changed socket cookie, another UID or incomplete inspection prevents admission.

For supervision and recovery on Linux, `process::tree` reads kernel parent records directly from procfs. It rechecks the saved root identities around two snapshots to guard against PID reuse. The released Linux listener inspection still uses `lsof`.

The agent matches socket inodes to [file descriptors](https://man7.org/linux/man-pages/man5/proc_pid_fd.5.html) held by the supervised group and follows parent relationships back to the live leader. After connect, the client's kernel socket cookie must match the TCP record. The reverse tuple must resolve to the actual accepted socket in the verified group. An accepted descriptor moving between workers can be observed again for that same socket. The agent never retries application writes.

This path requires Linux with pidfd support, TCP socket diagnostics and readable procfs process, task and descriptor information. A server that defers accept until it receives bytes, or that does not accept within 500 ms, can be refused. Container port forwarders outside the supervised group require separate evidence. The macOS adapter remains unavailable. A native command can bind other sockets or transfer descriptors. These checks cannot confine host code.

## Reproduce

```sh
cargo test --locked --lib process::
cargo test --locked --test native_listener
scripts/check-native-listener
```

The Linux script runs the three explicitly isolated cases. It requires Node, Python 3, Linux user and network namespaces, subordinate UID and GID ranges, util-linux and iproute2. The script uses a private loopback network and temporary filesystem. It checks the named tests actually ran. The test processes receive an empty executable search path.

On 19 December 2026, Linux x86-64 kernel 7.2.11 with Rust 1.95 passed the nine regular socket tests plus all three isolated cases. Two concurrent unprivileged namespace users (1001 and 1002) each verified their own two-process tree, reached their service and rejected the other's port, including a conflict across IPv4 and IPv6. A separate case rejected `0.0.0.0`, `[::]` and a wildcard added beside a previously verified IPv6 listener.

An initial Node 26.8.2 cluster run falsely refused 30 of 1,020 connections as the primary process handed a descriptor to a worker. Checking that same socket again within the supervised group resolved the race. The isolated regression test reached both workers. Four runs each passed 20 warmups and 1,000 fresh HTTP connections. The debug client's p95 time to obtain a verified connection ranged from 0.851 to 3.265 ms. Its descriptor count remained at eight. This measures the agent operation alone. It does not measure end-to-end ingress latency, prove installed account isolation or cover service shutdown and publication withdrawal.
