# Crash cleanup for offline reviews

`scripts/check-pr-vm` and `scripts/check-guest-route` give every run its own
Linux PID and mount namespaces. Killing a run can bypass shell traps. The
kernel still has enough information to tear down that generation.

1. [unshare](https://man7.org/linux/man-pages/man1/unshare.1.html) launches
   the guardian as PID 1. The outer process uses `--kill-child`. Killing it
   also kills the guardian.
2. The guardian mounts a new private tmpfs over `/dev/shm` inside the namespace
   and points `TMPDIR` there. Staging, sockets and the guest RAM image are
   confined to that filesystem. The host's existing mount is unchanged.
   Keep input packages, build paths and the trusted checkout outside
   `/dev/shm`. Allow up to 4 GiB of temporary storage per launch.
3. The guardian drops namespace capabilities for the harness and watches
   its child through a [pidfd](https://man7.org/linux/man-pages/man2/pidfd_open.2.html).
   The 300-second outer deadline includes preparation and compilation.
   It counts suspend time and is checked at least every quarter second
   while the guardian can run. The shorter guest and session deadlines
   still apply.
4. On harness exit, signal or deadline the guardian exits. Linux
   [terminates all remaining processes in that PID namespace](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html),
   including detached children. Releasing the last references to the
   private mount releases its contents. A new run always starts with a
   fresh mount and fresh approval state.

This requires an unprivileged Linux account, user namespaces, pidfds and
util-linux with `--keep-caps`, `--kill-child` and `setpriv`. A failed namespace
or mount setup aborts the check. Run the regression without KVM using
`python3 -IB tests/test_review_guard.py`. It kills the wrapper, guardian and
harness separately, freezes a harness until timeout, checks detached worker
death and checks that another generation and a retained file survive.

## Scope

Only trusted synthetic checks use this launcher. It creates no durable guest
disk or host route, replays no stored PID and scans no directories on
restart. A host reboot drops the volatile stages by construction. The check
does not reboot the host. It cannot clean up historical leftovers, retained
[task disks](handoff.md), external resources or files created outside the
private mount. Temp files can enter swap. This provides no secure erasure
guarantee. A stalled guardian or kernel may delay a deadline.

Keep the host driver trusted. It can access files owned by the caller.
A production service with persistent storage or a separate ingress must
also reconcile those durable resources and expire grants independently.
