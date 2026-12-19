"""Observe our own installer child on x86-64 Linux inside the test VM.

Stop just after a durable write or completion of an OS identity helper.
Polling the filesystem alone would leave a race with the next mutation.
No injection hooks or changes to the candidate executable are needed.
"""
import ctypes
import os
from pathlib import Path
import signal
import struct
import subprocess

TRACEME, DETACH, SYSCALL, SETOPTIONS, GET_INFO = 0, 17, 24, 0x4200, 0x420E
TRACESYSGOOD, EXITKILL = 1, 1 << 20
ENTRY, EXIT = 1, 2
WAIT4, FSYNC = 61, 74  # Linux x86-64 syscall numbers
LIBC = ctypes.CDLL(None, use_errno=True)


def trace(request, pid=0, addr=0, data=0):
    if LIBC.ptrace(request, pid, addr, data) == -1:
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err))


def interrupt(command, label, reached, race=None):
    if (not __debug__ or os.geteuid() or os.uname().machine != "x86_64"
            or Path(__file__) != Path("/faults.py")
            or "parcelavm" not in Path("/proc/cmdline").read_text().split()):
        raise SystemExit(2)
    assert not reached(), ("already reached", label)
    print("Interrupt after", label)
    with subprocess.Popen(command, preexec_fn=lambda: trace(TRACEME),
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as proc:
        pid = proc.pid
        try:
            status = os.waitpid(pid, 0)[1]
            assert os.WIFSTOPPED(status) and os.WSTOPSIG(status) == signal.SIGTRAP
            trace(SETOPTIONS, pid, 0, TRACESYSGOOD | EXITKILL)
            deliver = 0
            info = ctypes.create_string_buffer(128)
            operation = None
            while True:
                trace(SYSCALL, pid, 0, deliver)
                status = os.waitpid(pid, 0)[1]
                if not os.WIFSTOPPED(status):
                    proc.returncode = os.waitstatus_to_exitcode(status)
                    raise AssertionError(("checkpoint missed", label, proc.returncode,
                                          proc.stderr.read()[-650:]))
                deliver = os.WSTOPSIG(status)
                if deliver != signal.SIGTRAP | 0x80:
                    continue
                deliver = 0
                trace(GET_INFO, pid, len(info), ctypes.byref(info))
                # ptrace_syscall_info starts with op, arch, IP and SP. The
                # first union field is either the syscall number or result.
                event, value = struct.unpack_from("=B23xq", info)
                if event == ENTRY:
                    operation = value
                elif event == EXIT and value >= 0 and operation in (FSYNC, WAIT4) and reached():
                    if race:
                        race()
                        trace(DETACH, pid)
                        error = proc.communicate(timeout=32)[1]
                        assert proc.returncode > 0 and b"handover rolled back" in error, error[-650:]
                    return
        finally:
            if proc.returncode is None:
                os.kill(pid, signal.SIGKILL)
                assert proc.wait() == -signal.SIGKILL
