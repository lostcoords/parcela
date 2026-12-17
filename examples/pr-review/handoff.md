# Hand a trusted task to another editor

The [sandbox design](sandbox-design.md) separates a retained worktree, a live
VM and an editor session. This offline test exercises that separation across
two pairs of guest boots and a separate deadline test. It accepts only signed
Arch package inputs and always runs the same synthetic workload. There is no
GitHub, agent or PR execution interface here.

Use the [capacity test prerequisites and packages](capacity.md#reproduce).
The kernel also needs built-in virtio PCI, virtio block and ext4 support.

```sh
CARGO_NET_OFFLINE=true scripts/check-handoff-vm \
  /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/lsof-VERSION-x86_64.pkg.tar.zst \
  /path/to/git-VERSION-x86_64.pkg.tar.zst \
  /path/to/jujutsu-VERSION-x86_64.pkg.tar.zst \
  /path/to/zlib-ng-VERSION-x86_64.pkg.tar.zst
```

1. The host creates temporary 128 MiB raw disks for two independent tasks.
   Each has a synthetic owner, trust level and credential scope. The host
   grants one editor a random 60-second lease per task. It locks each task
   through guest shutdown and refuses competing sessions and live release.
2. Two VMs run concurrently, each with one vCPU and 3 GiB RAM. Each guest
   creates a clean Git checkout, then uses `parcela create` to make a linked
   candidate worktree. Its first editor changes a tracked file, adds an
   untracked file and checks its private HTTPS page. The disk holds the Git
   files, test result, checksums and one saved data file. The guest unmounts
   the disk and powers off. The host records the reviewed commit.
3. The host releases the first editor. A new session needs explicit retention
   (180 seconds here) and matching policy. A stale lease cannot run a task or
   release its successor. A valid lease cannot open the other task.
4. Two fresh VMs attach the retained disks. Each checks that its boot ID
   changed, the original checkout remains clean, the recorded SHA matches,
   both pending files and the previous result survived, and the saved data
   loads into a new `PARCELA_DATA_DIR`. The second editor verifies TLS with
   the fresh guest CA, then edits the candidate again.
5. The test advances the stored deadlines to exercise expired session and
   retention checks, explicitly discards both disks and verifies that neither
   can be reopened.
6. A fifth guest keeps serving until its 12-second editor lease runs out.
   The host rechecks remaining time against Linux uptime immediately before
   launching QEMU and enforces the resulting timeout. The test requires a
   verified live page, a timeout exit, removal of the QEMU PID file and
   refusal to reopen the interrupted disk.

Only the guest mounts its filesystem. The editor token stays on the host.
Neither guest exposes a shell. A failed boot leaves a host marker that
prevents automatic reformatting within the test. Normal exit removes staging.
Killing the harness with `SIGKILL` can leave QEMU running until its timeout
and staging files behind. Host crashes, suspend during a running VM and
automatic recovery are outside this test. The short-lived files, advisory
locks and synthetic policy labels exercise a local controller with cooperative
editors. Production needs an authenticated broker, immutable revision and
policy checks, durable fencing, a retention reaper and protected storage. Git
worktrees share repository metadata. Isolate untrusted code in a separate
disposable guest and never attach a trusted task disk to it.
