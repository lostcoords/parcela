# Review deadlines across guest suspend and reset

This check treats a disposable x86-64 KVM guest as the machine running Parcela.
It exercises the actual review watchdog against a harmless sleep process. The
guest has only RAM and loopback. Its [QMP control channel](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html)
is a pipe between the check and its own QEMU child.

Run from a trusted Parcela checkout as an ordinary account with KVM access,
the [review image build tools](README.md#build-a-private-review-image), a
kernel with ACPI S3 support and the matching signed Arch bootstrap and packages.
Keep detached signatures next to the downloads.

```sh
scripts/check-review-power /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/lsof-VERSION-x86_64.pkg.tar.zst \
  /path/to/python-VERSION-x86_64.pkg.tar.zst
```

1. The guest records its boot ID in a volatile file and starts the production
   watchdog with a five-second deadline. It verifies a dedicated VM marker,
   PID 1 parent, kernel command line and loopback-only network before requesting
   [deep sleep](https://www.kernel.org/doc/html/latest/admin-guide/pm/sleep-states.html).
2. The check waits for QEMU's suspend event. After eight seconds it wakes the
   guest. The guest measures sleep by comparing `CLOCK_BOOTTIME` against
   `CLOCK_MONOTONIC`. It requires at least five seconds asleep, fewer than four
   seconds awake and watchdog timeout status 124. The original child must have
   exited and been reaped.
3. During a second active run the controller requests a hard VM reset. The
   kernel boots again from the original RAM image. A different boot ID and
   absence of the previous volatile generation marker are both required.

This covers virtual ACPI suspend, hard reset and a watchdog supervising a
substitute process. It leaves the physical host running. It cannot establish
physical firmware behaviour, hibernation support, nested virtualization,
persistence of external state or the exact scheduling order of the first
instructions after resume. Use `scripts/check-review-capture` separately for
the actual QEMU launcher's abrupt owner death and screenshot path.
