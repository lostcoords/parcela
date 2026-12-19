"""Installed review service and nested KVM. Only in the no-NIC device guest."""
import contextlib
import hashlib
import json
import os
from pathlib import Path
import pwd
import secrets
import select
import shutil
import signal
import socket
import sqlite3
import stat
import struct
import subprocess
import tempfile
import threading
import time
import uuid

import device
import reviews
from accounts import poll, run
from reviews import CREDS, ROLE, STATE, UNIT, check

ASSETS = Path("/opt/parcela/review")
BUDGET = STATE / "budget"
PROVIDER = Path("/run/provider")
CHROMIUM = "/usr/lib/chromium/chromium"
BRAVE = "/opt/brave-bin/brave"
ENV = {"PATH": "/usr/bin", "PARCELA_NO_TRUST": "1"}


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def runtime():
    for module in Path("/modules/order").read_text().splitlines():
        check("insmod", "/modules/" + module)
    check("udevadm", "settle")
    kvm = Path("/dev/kvm")
    assert stat.S_ISCHR(kvm.stat().st_mode)
    shutil.chown(kvm, "root", ROLE)
    kvm.chmod(0o660)
    for user in ["parcela-edge", "alice", "bob", "observer"]:
        run(user, "test", "-r", str(kvm), success=False)
    assets = ASSETS / "runtime"
    for name in ["bin", "lib", "share/qemu"]:
        (assets / name).mkdir(mode=0o755, parents=True)
    for name in ["lib", "share/qemu"]:
        check("mount", "--bind", "/usr/" + name, assets / name)
    executable = assets / "bin/qemu-system-x86_64"
    shutil.copyfile("/usr/bin/qemu-system-x86_64", executable)
    executable.chmod(0o755)
    accounts = json.loads(reviews.MACHINE.read_text())["accounts"]
    owner, = [a["id"] for a in accounts if a["login"] == "alice"]
    image = Path("/image")
    manifest = json.loads((image / "manifest.json").read_text())
    manifest["account"] = owner
    target = ASSETS / "manifest.json"
    target.write_text(json.dumps(manifest))
    target.chmod(0o444)
    for name in ["kernel", "initrd"]:
        shutil.copyfile(image / name, ASSETS / name)
        (ASSETS / name).chmod(0o444)
    return dict(manifest_sha256=digest(target), emulator_sha256=digest(executable),
                max_lifetime_seconds=75)


def provision_budget():
    uid = pwd.getpwnam(ROLE).pw_uid
    BUDGET.mkdir(mode=0o700)
    os.chown(BUDGET, uid, uid)
    result = subprocess.run(["/budget", "--provision"], check=True, cwd="/", text=True,
                            user=uid, group=uid, extra_groups=[], timeout=10,
                            env={**ENV, "PARCELA_TEST_REVIEW_BUDGET": str(BUDGET)},
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
    return str(uuid.UUID(result.stdout.strip()))


def records():
    with contextlib.closing(sqlite3.connect(f"file:{BUDGET}/review.sqlite3?mode=ro", uri=True)) as db:
        return dict(db.execute("SELECT run, outcome FROM runs"))


def pending():
    active = [run for run, outcome in records().items() if outcome is None]
    assert len(active) <= 1
    return active[0] if active else None


def answer(sock):
    # Only a single-label wildcard in the synthetic preview zone. No proxy
    # resolver, external names, or connections outside this guest.
    suffix = b"\x04apps\x07preview\x04test\0"
    while True:
        query, peer = sock.recvfrom(4096)
        if len(query) < 19 or query[4:6] != b"\0\1":
            continue
        end = query.find(b"\0", 12) + 1
        if end <= 12 or len(query) < end + 4:
            continue
        valid = 1 <= query[12] <= 63 and query[13 + query[12]:end].lower() == suffix
        include = valid and query[end:end + 4] == b"\0\1\0\1"
        header = struct.pack("!5H", 0x8180 if valid else 0x8183, 1, int(include), 0, 0)
        reply = query[:2] + header + query[12:end + 4]
        if include:
            reply += struct.pack("!HHHIH", 0xc00c, 1, 1, 1, 4) + socket.inet_aton("100.64.77.1")
        sock.sendto(reply, peer)


def names(first):
    if first:
        with open("/etc/hosts", "a") as hosts:
            hosts.write("\n127.0.0.1 github.com api.github.com\n")
        nss = Path("/etc/nsswitch.conf")
        nss.write_text("".join("hosts: files dns\n" if line.startswith("hosts:") else line
                               for line in nss.read_text().splitlines(keepends=True)))
        config = Path("/etc/resolv.conf")
        config.unlink(missing_ok=True)
        config.write_text("nameserver 127.0.0.1\noptions timeout:1 attempts:1\n")
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(("127.0.0.1", 53))
    threading.Thread(target=answer, args=(sock,), daemon=True).start()
    assert socket.gethostbyname("probe.apps.preview.test.") == "100.64.77.1"
    assert socket.gethostbyname("api.github.com") == "127.0.0.1"


@contextlib.contextmanager
def provider():
    PROVIDER.mkdir(mode=0o700)
    request = PROVIDER / "tls.csr"
    extensions = PROVIDER / "extensions"
    extensions.write_text("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
                          "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:github.com,DNS:api.github.com\n")
    key = PROVIDER / "tls.key"
    check("openssl", "req", "-new", "-newkey", "ec", "-nodes", "-pkeyopt",
          "ec_paramgen_curve:prime256v1", "-subj", "/CN=github.com", "-keyout", key, "-out", request)
    key.chmod(0o600)
    check("openssl", "x509", "-req", "-in", request, "-CA", device.ROOT,
          "-CAkey", "/root/device-root.key", "-set_serial", str(secrets.randbits(120)),
          "-days", "1", "-extfile", extensions, "-out", PROVIDER / "tls.pem")
    check("openssl", "rsa", "-in", CREDS / "github.pem", "-RSAPublicKey_out",
          "-outform", "DER", "-out", PROVIDER / "app.der")
    with subprocess.Popen(["/driver", "--ignored", "--exact", "review::fixture::installed::serve"],
                          cwd="/", env=ENV, stdin=subprocess.DEVNULL) as driver:
        try:
            poll(lambda: (PROVIDER / "ready").is_file(), 6)
            yield
        finally:
            (PROVIDER / "stop").touch()
            assert driver.wait(timeout=5) == 0


def counts():
    issued, revoked = (PROVIDER / "counts").read_text().split()
    return int(issued), int(revoked)


def watch_guest(execution):
    with contextlib.closing(sqlite3.connect(f"file:{BUDGET}/review.sqlite3?mode=ro", uri=True)) as db:
        raw, = db.execute("SELECT audit FROM runs WHERE finished IS NULL").fetchone()
    audit = json.loads(raw)
    assert audit["approved"]["image"] == execution["manifest_sha256"]
    assert audit["approved"]["actor"] == 2 and audit["approved"]["pull"] == 42
    assert audit["controller"]["pid"] == reviews.pid()
    running = audit["phase"]["running"]
    uid = pwd.getpwnam(ROLE).pw_uid
    group = Path("/sys/fs/cgroup/system.slice", UNIT)
    assert (group / "pids.max").read_text().strip() == "128"
    assert int((group / "memory.max").read_text()) == 2304 * 1024**2
    quota, period = map(int, (group / "cpu.max").read_text().split())
    assert quota == 2 * period and int((group / "memory.swap.max").read_text()) == 0
    handles = []
    for role, reference in [("launcher", Path("/usr/bin/bwrap")),
                            ("emulator", ASSETS / "runtime/bin/qemu-system-x86_64")]:
        pid = running[role]["pid"]
        proc = Path("/proc", str(pid))
        handles.append(os.pidfd_open(pid))
        assert proc.stat().st_uid == uid and (proc / "exe").samefile(reference)
        assert (proc / "cgroup").read_text().strip() == f"0::/system.slice/{UNIT}"
    peak = int((group / "memory.peak").read_text()) // 1024**2
    print("PASS verified launcher, emulator and service resource limits, peak so far", peak, "MiB")
    return handles


def verify_exit(handles):
    assert len(handles) == 2
    for handle in handles:
        poller = select.poll()
        poller.register(handle, select.POLLIN)
        assert poller.poll(3500), "guest survived withdrawal"
        os.close(handle)


def exercise(executable, mode, execution):
    observer = pwd.getpwnam("observer")
    uid, gid = observer.pw_uid, observer.pw_gid
    folder = Path(tempfile.mkdtemp(dir="/tmp"))
    shutil.copyfile(device.ROOT, folder / "operator.pem")
    os.chown(folder, uid, gid)
    env = dict(ENV, HOME=str(folder), PARCELA_CHROMIUM_EXECUTABLE=executable,
               PARCELA_TEST_CONTROL_PORT="36441", PARCELA_TEST_INSTALLED="1")
    argv = ["node", "/suite/check-control.mjs", "--pipe", mode, execution["manifest_sha256"]]
    handles = []
    started = time.clock_gettime(time.CLOCK_BOOTTIME)
    before = records()
    issued, revoked = counts()
    assert issued == revoked and pending() is None
    print("GUEST installed", Path(executable).name, mode)
    with subprocess.Popen(argv, user=uid, group=gid, extra_groups=[], cwd=folder, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        try:
            print("CONTROL ready", file=child.stdin, flush=True)
            for line in child.stdout:
                if not line.startswith("REQUEST "):
                    print("Browser", line.rstrip())
                    continue
                command = line[8:].strip()
                if command == "exit":
                    print("CONTROL closed", file=child.stdin, flush=True)
                    break
                response = "ok"
                if command == "state":
                    current, closed = counts()
                    busy = pending() is not None
                    holding = (PROVIDER / "holding").is_file()
                    response = f"{current - issued} {closed - revoked} {busy} {holding}".lower()
                elif command == "running":
                    assert not handles
                    handles = watch_guest(execution)
                elif command == "hold" and mode == "policy":
                    (PROVIDER / "hold").touch()
                elif command == "withdraw" and mode == "policy":
                    assert pending() and (PROVIDER / "holding").exists()
                    # Stop authorizing this service while GitHub is busy.
                    (reviews.CONFIG / "settings.json").chmod(0o400)
                    (PROVIDER / "release").touch()
                elif command == mode and mode in ("suspend", "watchdog"):
                    import review_suspend
                    review_suspend.cycle(mode, execution["max_lifetime_seconds"], started, handles, child, pending)
                elif command == mode == "dismiss":
                    (PROVIDER / "dismiss").touch()
                elif command == mode == "peer":
                    device.marker("offline-1")
                elif command == mode == "retire":
                    policy = json.loads(device.APPROVED.read_text())["tailnet"]
                    del policy["review"]
                    device.provision(policy)
                    assert not reviews.FILE.exists() and not reviews.RUNTIME.exists()
                elif command == mode == "crash":
                    pid = reviews.pid()
                    assert pid > 1 and pending()
                    assert Path(f"/proc/{pid}").stat().st_uid == pwd.getpwnam(ROLE).pw_uid
                    os.kill(pid, signal.SIGKILL)
                else:
                    raise AssertionError("unexpected driver request")
                print("CONTROL", response, file=child.stdin, flush=True)
            else:
                raise RuntimeError("browser exited before driver shutdown")
            assert child.wait(timeout=10) == 0
        finally:
            if child.poll() is None:
                child.kill()
    after = records()
    if mode == "listing":
        assert before == after and not handles
    elif mode == "policy":
        added, = set(after) - set(before)
        assert not handles and after[added] == "cancelled"
        (reviews.CONFIG / "settings.json").chmod(0o440)
        (PROVIDER / "hold").unlink()
        (PROVIDER / "release").unlink()
        check("systemctl", "restart", UNIT)
    else:
        verify_exit(handles)
        if mode in ("suspend", "watchdog"):
            added, = set(after) - set(before)
            assert after[added] == "stopped"
            print("PASS verified guest exit, confirmed drain and durable slot release after resume")
    if mode == "peer":
        (device.ZONE / "offline-1").unlink()
    if mode == "dismiss":
        (PROVIDER / "dismiss").unlink()
    if mode == "retire":
        added, = set(after) - set(before)
        assert after[added] == "stopped"
    else:
        poll(reviews.ready, 25)
    assert (pending() is not None) == (mode == "crash")
    print("PASS installed", Path(executable).name, mode)


def first(policy, assets):
    execution = dict(assets, budget_id=provision_budget())
    policy.update(names="domains", review={**reviews.POLICY, "github": {
        "client_id": "Iv1ReviewFixture", "repository": 1, "slug": "acme/shop",
        "installation": 23, "authors": [3], "reviewers": [2], "execution": execution}})
    result = device.provision(policy)
    assert result["review"]["execution"]
    poll(reviews.ready, 25)
    assert reviews.denied(2)
    if "parcelareviewsuspend" in Path("/proc/cmdline").read_text().split():
        exercise(CHROMIUM, "suspend", execution)
        exercise(BRAVE, "watchdog", execution)
        return
    exercise(CHROMIUM, "stop", execution)
    exercise(BRAVE, "dismiss", execution)
    exercise(CHROMIUM, "peer", execution)
    exercise(BRAVE, "crash", execution)
    run_id = pending()
    assert run_id
    execution["recover_after_reboot"] = run_id
    device.provision(policy)
    poll(reviews.ready, 25)
    assert pending() == run_id
    del execution["recover_after_reboot"]
    device.provision(policy)
    poll(reviews.ready, 25)
    assert pending() == run_id
    print("PASS explicit same-boot recovery refused, reservation survives service restart")
    shutil.copytree(device.ZONE, device.SAVED)


def second(policy, assets):
    execution = policy["review"]["github"]["execution"]
    assert all(execution[key] == value for key, value in assets.items())
    run_id = pending()
    assert run_id and not list(Path("/run/systemd/sessions").glob("[0-9]*"))
    check("systemctl", "restart", UNIT)
    poll(reviews.ready, 25)
    assert pending() == run_id
    execution["recover_after_reboot"] = str(uuid.uuid4())
    device.provision(policy)
    poll(reviews.ready, 25)
    assert pending() == run_id
    # Mode 0744 is readable and has an execute bit, but the service UID
    # cannot execute it. Prove that maintenance still works in inbox mode.
    emulator = ASSETS / "runtime/bin/qemu-system-x86_64"
    emulator.chmod(0o744)
    execution["recover_after_reboot"] = run_id
    device.provision(policy)
    poll(reviews.ready, 25)
    assert pending() is None and records()[run_id] == "reconciled"
    print("PASS no-login cold boot preserves the reservation until the exact prior run is acknowledged")
    exercise(CHROMIUM, "listing", execution)
    emulator.chmod(0o755)
    # Mask one controller file only inside the service's mount namespace.
    # The limits on this test VM remain enforced by the kernel throughout.
    dropin = Path("/run/systemd/system", UNIT + ".d", "limit.conf")
    dropin.parent.mkdir()
    dropin.write_text(f"[Service]\nInaccessiblePaths=/sys/fs/cgroup/system.slice/{UNIT}/cpu.max\n")
    check("systemctl", "daemon-reload")
    check("systemctl", "restart", UNIT)
    poll(reviews.ready, 25)
    assert "review resource limits unavailable" in check(
        "journalctl", "-b", "--no-pager", "-u", UNIT, "-o", "cat")
    exercise(BRAVE, "listing", execution)
    dropin.unlink()
    dropin.parent.rmdir()
    check("systemctl", "daemon-reload")
    check("systemctl", "restart", UNIT)
    poll(reviews.ready, 25)
    exercise(BRAVE, "stop", execution)
    exercise(CHROMIUM, "policy", execution)
    exercise(BRAVE, "retire", execution)
    report = json.loads(check(device.STAGE, "--json", "uninstall"))
    assert report["tailnet"]["logout"] == "logged_out"
    assert not reviews.FILE.exists() and not reviews.RUNTIME.exists()
    assert (CREDS / "github.pem").exists() and records()[run_id] == "reconciled"
    print("PASS installed preview teardown retains the private audit and removes the service")


def main():
    if not __debug__ or os.geteuid() or Path(__file__) != Path("/native-device.py"):
        raise SystemExit("expected the disposable device guest")
    assert "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    serial = Path("/sys/block/vda/serial").read_text().strip()
    assert serial in ("device-install", "device-reboot")
    install = serial == "device-install"
    if install:
        device.prepare()
        reviews.account()
        (CREDS / "client.secret").write_text("disposable")
    else:
        shutil.copytree(device.SAVED, device.ZONE)
        for path in [device.ZONE, *device.ZONE.iterdir()]:
            device.edge_file(path)
    names(install)
    policy = json.loads(device.APPROVED.read_text())["tailnet"]
    assets = runtime()
    limit = Path("/proc/sys/user/max_user_namespaces")
    host_limit = limit.read_text()
    run(ROLE, "test", "-w", str(limit), success=False)
    with provider():
        if install:
            first(policy, assets)
        else:
            second(policy, assets)
    assert limit.read_text() == host_limit


if __name__ == "__main__":
    main()
