#!/usr/bin/python3 -ISBu
"""Trusted supervisor for the offline, nested-KVM review test only."""
import contextlib
import hashlib
import os
from pathlib import Path
import shutil
import signal
import socket
import stat
import subprocess
import sys


EDGE, SERVICE, BROWSER = 1511, 1512, 1513
SOCKET = Path("/run/parcela/review/control.sock")
IMAGE = Path("/image")
ENV = {"PATH": "/usr/bin", "PARCELA_NO_TRUST": "1", "PARCELA_TEST_CONTROL_PORT": "36448"}
CASES = ("listing", "stop", "tabs", "peer", "shutdown", "hold", "confirm", "preboot", "withdraw", "changed", "inbox", "token", "head", "access", "dismiss", "logout", "renewal")
COMMANDS = {"state", "peer", "shutdown", "hold", "preboot", "postboot", "lose-revoke", "warning", "withdraw", "release", "head", "dismiss", "access", "renewal"}


def digest(path):
    with open(path, "rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def setup():
    if os.geteuid() != 0 or os.getppid() != 1:
        raise SystemExit("expected root supervisor")
    os.umask(0o077)
    print(f"\nGUEST {os.uname().release} nested KVM, loopback only")
    os.chmod("/tmp", 0o1777)
    subprocess.run(["/usr/bin/ip", "link", "set", "lo", "up"], check=True)
    for module in Path("/modules/order").read_text().splitlines():
        subprocess.run(["/usr/bin/insmod", "/modules/" + module], check=True)
    subprocess.run(["/usr/bin/udevadm", "settle"], check=True)
    assert stat.S_ISCHR(os.stat("/dev/kvm").st_mode)
    os.chown("/dev/kvm", 0, SERVICE)
    os.chmod("/dev/kvm", 0o660)
    SOCKET.parent.parent.mkdir()
    SOCKET.parent.parent.chmod(0o755)
    SOCKET.parent.mkdir()
    os.chown(SOCKET.parent, SERVICE, EDGE)
    SOCKET.parent.chmod(0o2750)
    for file in IMAGE.iterdir():
        os.chown(file, 0, SERVICE)


def account(uid, cwd):
    return dict(user=uid, group=uid, extra_groups=[], cwd=cwd, env={**ENV, "HOME": str(cwd)})


def probe_access():
    """Run as each unprivileged client, with exactly the driver's groups."""
    uid = os.getuid()
    assert uid in (EDGE, BROWSER) and uid == os.getgid() and not os.getgroups()
    service = Path.cwd().parent / "service"
    for name, flags in [("/dev/kvm", os.O_RDWR), (service, os.O_RDONLY)]:
        try:
            os.open(name, flags)
        except PermissionError:
            continue
        raise AssertionError("private service resources accessible")
    assert not os.access(service, os.X_OK)
    if uid == BROWSER:
        with socket.socket(socket.AF_UNIX) as client:
            try:
                client.connect(str(SOCKET))
            except PermissionError:
                return
            raise AssertionError("browser reached control socket")


def prepare_browser(edge, browser):
    meta = SOCKET.lstat()
    assert stat.S_ISSOCK(meta.st_mode)
    assert (meta.st_uid, meta.st_gid, stat.S_IMODE(meta.st_mode)) == (SERVICE, EDGE, 0o660)
    for uid, cwd in [(EDGE, edge), (BROWSER, browser)]:
        subprocess.run(["/check", "--probe-access"], **account(uid, cwd), check=True)
    # Copy only the public trust anchor. Refuse links in a role-owned directory.
    fd = os.open(edge / "operator.pem", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as certificate:
        meta = os.fstat(fd)
        assert stat.S_ISREG(meta.st_mode) and meta.st_uid == EDGE and meta.st_nlink == 1
        with (browser / "operator.pem").open("xb") as public:
            public.write(certificate.read())
            os.fchown(public.fileno(), BROWSER, BROWSER)


@contextlib.contextmanager
def process(argv, uid, cwd, **env):
    options = account(uid, cwd)
    options["env"].update(env)
    with subprocess.Popen(argv, **options, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        try:
            yield child
            assert child.wait(timeout=10) == 0, argv[0]
        finally:
            if child.poll() is None:
                child.kill()


def control(child, command=None):
    if command:
        print(command, file=child.stdin, flush=True)
    for line in child.stdout:
        if line.startswith("CONTROL "):
            return line.strip()
    raise RuntimeError(f"{child.args[3]} terminated unexpectedly")


@contextlib.contextmanager
def driver(role, uid, cwd, mode, **env):
    argv = ["/driver", "--ignored", "--exact", f"review::control::tests::{role}_process", "--nocapture"]
    with process(argv, uid, cwd, PARCELA_TEST_CONTROL_VM="0" if mode == "listing" else "1", **env) as child:
        assert control(child) == "CONTROL ready"
        yield child


def exercise(executable, mode, qemu_hash, review_hash):
    signal.alarm(100)
    case = Path("/") / (Path(executable).name + "-" + mode)
    print("GUEST", case.name)
    case.mkdir()
    case.chmod(0o755)
    service, edge, browser = (case / name for name in ("service", "edge", "browser"))
    for uid, folder in [(SERVICE, service), (EDGE, edge), (BROWSER, browser)]:
        folder.mkdir(mode=0o700)
        os.chown(folder, uid, uid)
    vm = {}
    if mode != "listing":
        for file in IMAGE.iterdir():
            os.link(file, service / file.name)
        vm = dict(PARCELA_TEST_QEMU_USR="/usr", PARCELA_TEST_QEMU_HASH=qemu_hash,
                  PARCELA_TEST_REVIEW_HASH=review_hash)
    with driver("service", SERVICE, service, mode, **vm) as broker, driver("edge", EDGE, edge, mode) as listener:
        prepare_browser(edge, browser)
        argv = ["/usr/bin/node", "/suite/check-control.mjs", "--pipe", mode, review_hash]
        with process(argv, BROWSER, browser, PARCELA_CHROMIUM_EXECUTABLE=executable) as client:
            print("CONTROL ready", file=client.stdin, flush=True)
            for line in client.stdout:
                if not line.startswith("REQUEST "):
                    print("Browser", line.rstrip())
                    continue
                command = line[8:].strip()
                if command == "exit":
                    assert control(broker, command) == "CONTROL closed"
                    assert control(listener, command) == "CONTROL closed"
                    print("CONTROL closed", file=client.stdin, flush=True)
                    break
                assert command in COMMANDS
                reply = control(listener if command in ("peer", "withdraw") else broker, command)
                print(reply, file=client.stdin, flush=True)
            else:
                raise RuntimeError("browser exited before driver shutdown")
    # All three drivers exited cleanly. Free this case's browser profiles and
    # databases before the next scenario creates its NSS stores in the RAM guest.
    shutil.rmtree(case)
    signal.alarm(0)
    print("PASS", case.name)


if __name__ == "__main__":
    if (__file__ != "/check" or "parcelavm" not in Path("/proc/cmdline").read_text().split()
            or os.listdir("/sys/class/net") != ["lo"]):
        raise SystemExit("expected isolated RAM guest")
    if sys.argv == ["/check", "--probe-access"]:
        probe_access()
        sys.exit(0)
    setup()
    emulator = digest("/usr/bin/qemu-system-x86_64")
    manifest = digest(IMAGE / "manifest.json")
    for binary in ["/usr/lib/chromium/chromium", "/opt/brave-bin/brave"]:
        for scenario in CASES:
            exercise(binary, scenario, emulator, manifest)
    print("PASS service-only KVM and private directory, edge-only control socket, sandboxed browsers")
    print("PARCELA-REVIEW-ROLES-COMPLETE")
