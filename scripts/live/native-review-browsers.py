"""Sandboxed browser clients for the networkless installed review guest."""
import contextlib
from dataclasses import dataclass
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import sqlite3
import subprocess
import tempfile
import time
import uuid

import device
from accounts import poll
from reviews import MACHINE, STATE, UNIT, pid as service_pid

GROUP = Path("/sys/fs/cgroup/system.slice", UNIT)
ASSETS = Path("/opt/parcela/review")
BUDGET = STATE / "budget"
PROVIDER = Path("/run/provider")
CHROMIUM = "/usr/lib/chromium/chromium"
BRAVE = "/opt/brave-bin/brave"
ENV = {"PATH": "/usr/bin", "PARCELA_NO_TRUST": "1"}


def records():
    with contextlib.closing(sqlite3.connect(f"file:{BUDGET}/review.sqlite3?mode=ro", uri=True)) as db:
        return dict(db.execute("SELECT run, outcome FROM runs"))


def pending():
    active = [run for run, outcome in records().items() if outcome is None]
    assert len(active) <= 1
    return active[0] if active else None


def counts():
    issued, revoked = (PROVIDER / "counts").read_text().split()
    return int(issued), int(revoked)


def audit(run):
    with contextlib.closing(sqlite3.connect(f"file:{BUDGET}/review.sqlite3?mode=ro", uri=True)) as db:
        raw, = db.execute("SELECT audit FROM runs WHERE run=?", (run,)).fetchone()
    return json.loads(raw)


def browser(executable, mode, execution, login="observer", peer=1):
    user = pwd.getpwnam(login)
    uid, gid = user.pw_uid, user.pw_gid
    folder = Path(tempfile.mkdtemp(dir="/tmp"))
    shutil.copyfile(device.ROOT, folder / "operator.pem")
    os.chown(folder, uid, gid)
    env = dict(ENV, HOME=str(folder), PARCELA_CHROMIUM_EXECUTABLE=executable,
               PARCELA_TEST_CONTROL_PORT=str(36440 + peer), PARCELA_TEST_INSTALLED="1")
    argv = ["node", "/suite/check-control.mjs", "--pipe", mode, execution["manifest_sha256"]]
    return subprocess.Popen(argv, user=uid, group=gid, extra_groups=[], cwd=folder, env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)


def check_limits():
    assert (GROUP / "pids.max").read_text().strip() == "128"
    assert int((GROUP / "memory.max").read_text()) == 2304 * 1024**2
    quota, period = map(int, (GROUP / "cpu.max").read_text().split())
    assert quota == 2 * period and int((GROUP / "memory.swap.max").read_text()) == 0


def processes():
    return set(map(int, (GROUP / "cgroup.procs").read_text().split()))


@dataclass
class Usage:
    cpu_us: int
    throttled: int
    memory: int
    tasks: int
    processes: set[int]


def sample():
    def counters(name):
        lines = (GROUP / name).read_text().splitlines()
        return {key: int(value) for key, value in (line.split() for line in lines)}

    check_limits()
    memory = counters("memory.events")
    assert memory["max"] == memory["oom"] == memory["oom_kill"] == 0
    assert counters("pids.events")["max"] == 0
    assert int((GROUP / "memory.swap.current").read_text()) == 0
    cpu = counters("cpu.stat")
    return Usage(cpu["usage_usec"], cpu["nr_throttled"], int((GROUP / "memory.current").read_text()),
                 int((GROUP / "pids.current").read_text()), processes())


def start_sample(peak, controller):
    # Linux resets memory.peak only for reads through this file descriptor.
    # Keep it open through teardown so a previous guest cannot set this peak.
    peak.seek(0)
    peak.write(b"0")
    idle = sample()
    assert idle.processes == {controller}
    return idle, time.monotonic()


def report_sample(turn, peak, elapsed, idle, running):
    poll(lambda: processes() == idle.processes, 3.5)
    stopped = sample()
    peak.seek(0)
    high = int(peak.read())
    assert stopped.processes == idle.processes
    assert idle.cpu_us < running.cpu_us <= stopped.cpu_us
    assert idle.throttled <= running.throttled <= stopped.throttled
    samples = idle, running, stopped
    assert high >= max(s.memory for s in samples)
    memory = "/".join(f"{s.memory / 2**20:.1f}" for s in samples)
    tasks = "/".join(str(s.tasks) for s in samples)
    counts = "/".join(str(len(s.processes)) for s in samples)
    cpu = "/".join(f"{(s.cpu_us - idle.cpu_us) / 1e6:.3f}" for s in (running, stopped))
    label = "race with provider hold" if turn == 1 else "fresh retry"
    print(f"PASS {label}, verified launcher, emulator and service limits, launch to verified app {elapsed:.3f}s, "
          f"job CPU to ready/stop {cpu}s, {stopped.throttled - idle.throttled} throttled periods, "
          f"peak {high / 2**20:.1f} MiB, idle/ready/stopped memory {memory} MiB, "
          f"tasks {tasks}, processes {counts}, "
          "zero memory or task limit hits and OOMs")


def emulators():
    active = set()
    for pid in processes():
        with contextlib.suppress(FileNotFoundError):
            if Path("/proc", str(pid), "exe").samefile(ASSETS / "runtime/bin/qemu-system-x86_64"):
                active.add(pid)
    return active


def tell(child, reply):
    print("CONTROL", reply, file=child.stdin, flush=True)


def expect(child, step):
    for line in child.stdout:
        if line.startswith("REQUEST "):
            command, _, value = line[8:].strip().partition(" ")
            assert command == step, f"expected {step} from browser"
            return value
        # Browser diagnostics can include request paths. Keep them out of the race report.
    raise RuntimeError(f"browser exited before {step}")


def race(execution, watch_guest, verify_exit):
    # Separate unprivileged OS accounts, profiles, SDK fixture peers and
    # approved GitHub identities. Both target Alice's one review installation.
    with browser(CHROMIUM, "race", execution) as first, \
            browser(BRAVE, "race", execution, "bob", 3) as second:
        clients = {2: first, 4: second}
        try:
            uids = {Path(f"/proc/{child.pid}").stat().st_uid for child in clients.values()}
            assert uids == {pwd.getpwnam(name).pw_uid for name in ("observer", "bob")}
            assert len(uids) == 2 and 0 not in uids
            with (GROUP / "memory.peak").open("r+b", buffering=0) as peak:
                compete(clients, execution, watch_guest, verify_exit, peak)
        finally:
            for child in clients.values():
                if child.poll() is None:
                    child.kill()


def compete(clients, execution, watch_guest, verify_exit, peak):
    before = records()
    issued, revoked = counts()
    assert issued == revoked and pending() is None
    reads = PROVIDER / "head-reads"
    baseline = int(reads.read_text())
    owner, = [a["id"] for a in json.loads(MACHINE.read_text())["accounts"] if a["login"] == "alice"]
    for child in clients.values():
        tell(child, "ready")
    offers = {actor: str(uuid.UUID(expect(child, "armed"))) for actor, child in clients.items()}
    assert len(set(offers.values())) == 2
    controller = service_pid()
    (PROVIDER / "race").touch()
    idle, started = start_sample(peak, controller)
    for child in clients.values():
        tell(child, "launch")
    for child in clients.values():
        expect(child, "submitted")
    # Both confirmations reached GitHub after the early availability check.
    # Keep source blocked until the losing browser has seen a busy response.
    poll((PROVIDER / "paired").is_file, 6)
    assert records() == before and counts() == (issued, revoked) and not emulators()
    (PROVIDER / "hold").touch()
    (PROVIDER / "race").unlink()
    poll((PROVIDER / "holding").is_file, 20)
    run = pending()
    winner, = [actor for actor, operation in offers.items() if operation == run]
    loser, = set(clients) - {winner}
    reserved = audit(run)
    assert reserved["phase"] == "reserved" and reserved["approved"]["actor"] == winner
    assert records() == {**before, run: None} and not emulators()
    assert counts() == (issued + 1, revoked)
    tell(clients[loser], "busy")
    expect(clients[loser], "busy")
    (PROVIDER / "hold").unlink()

    origins = set()
    for turn, actor in enumerate((winner, loser), 1):
        child = clients[actor]
        if turn == 2:
            # The failed operation cannot start later. Recheck and consent
            # again only after both kernel process handles report exit.
            tell(child, "retry")
            run = str(uuid.UUID(expect(child, "armed")))
            assert run not in offers.values() and records() == before
            idle, started = start_sample(peak, controller)
            tell(child, "launch")
            expect(child, "submitted")
        tell(child, "ready")
        origin = expect(child, "running")
        elapsed = time.monotonic() - started
        running = sample()
        assert re.fullmatch(r"https://pr-[a-z2-7]{16}\.apps\.preview\.test/", origin)
        assert origin not in origins
        origins.add(origin)
        assert records() == {**before, run: None}
        active = audit(run)
        approved = active["approved"]
        assert approved["run"] == run and approved["account"] == owner and approved["repository"] == 1
        assert approved["actor"] == actor and approved["pull"] == 42
        guest = active["phase"]["running"]
        assert {controller, guest["launcher"]["pid"], guest["emulator"]["pid"]} <= running.processes
        assert emulators() == {guest["emulator"]["pid"]}
        handles = watch_guest(execution, actor)
        assert counts() == (issued + turn, revoked + turn) and int(reads.read_text()) == baseline + turn
        if turn == 1:
            tell(clients[loser], origin)
            expect(clients[loser], "denied")
        tell(child, "stop")
        expect(child, "exit")
        verify_exit(handles)
        assert not emulators() and records() == {**before, run: "stopped"}
        assert audit(run)["approved"] == approved
        assert counts() == (issued + turn, revoked + turn) and int(reads.read_text()) == baseline + turn
        report_sample(turn, peak, elapsed, idle, running)
        before[run] = "stopped"
        tell(child, "closed")
        assert child.wait(timeout=10) == 0
    print("PASS two Linux accounts raced with distinct fixture reviewers and peers, one reservation,",
          "one source read and one guest, busy without queue, fresh consent after verified teardown")
