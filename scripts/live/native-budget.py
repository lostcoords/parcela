"""N6 and N7 on one installed HTTPS listener with two real account agents."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import ctypes
from functools import cache
import http.client
import json
import math
import os
from pathlib import Path
import platform
import pwd
import select
import ssl
import struct
import sys
from threading import Event
import time
from urllib.parse import urlsplit
from uuid import uuid4

import native_accounts as guest
from budget_app import BLOCK, TOTAL, block

MANIFEST = """version: 1
project: sample
services:
  web:
    command: exec /usr/bin/python -u /budget_app.py
    http: {healthcheck: /}
"""


def record(case, **fields):
    print(json.dumps({"case": case, **fields}))


@cache
def uid(login):
    return pwd.getpwnam(login).pw_uid


def provision(login, project, manifest):
    user = pwd.getpwnam(login)
    project.mkdir(mode=0o700)
    config = project / "parcela.yaml"
    config.write_text(manifest)
    for path in (project, config):
        os.chown(path, user.pw_uid, user.pw_gid)


def start(login):
    state = guest.cli(login, "up")
    assert state["ready"] and not state["shares"]
    (endpoint,) = state["endpoints"]
    assert endpoint["route"] == "published" and endpoint["transport"] == "loopback"
    for role in ("owner_pid", "agent_pid"):
        assert Path("/proc", str(state[role])).stat().st_uid == uid(login)
    return state


def stop(login, state):
    stopped = guest.cli(login, "down", "--if-run", state["run"])
    assert not stopped["active"] and stopped["state"] == "stopped", stopped


def stats(latencies):
    samples = sorted(latencies)
    return {"count": len(samples), **{
        f"p{p}": samples[math.ceil(len(samples) * p / 100) - 1]
        for p in (50, 95, 99)
    }}


def request(conn, login, expected=200, headers=None):
    sock = conn.sock
    conn.request("GET", "/", headers=headers or {})
    response = conn.getresponse()
    body = response.read()
    assert response.status == expected, (login, response.status, expected, body[:80])
    if expected == 200:
        assert body == str(uid(login)).encode(), (login, body[:80])
    assert conn.sock is sock and sock is not None, "keep-alive lost"


def timings(conn, headers):
    with closing(conn):
        for _ in range(50):
            request(conn, "alice", headers=headers)
        samples = []
        for _ in range(1000):
            start = time.monotonic()
            request(conn, "alice", headers=headers)
            samples.append(1000 * (time.monotonic() - start))
        return stats(samples)


def descriptors(pids):
    return {name: len(os.listdir(f"/proc/{pid}/fd")) for name, pid in pids.items()}


def idle(pids):
    # Exclude any transient descriptors opened by a concurrent lease renewal.
    samples = []
    for _ in range(20):
        time.sleep(0.01)
        samples.append(descriptors(pids))
    return {name: min(s[name] for s in samples) for name in pids}


def settled(pids, before):
    # A renewal can temporarily open files. Require both processes to return
    # to their idle counts together, with a deadline.
    deadline = time.monotonic() + 2
    while True:
        now = descriptors(pids)
        if all(now[key] <= before[key] for key in pids):
            return now
        assert time.monotonic() < deadline, (before, now)
        time.sleep(0.02)


def resident(pids, field):
    sizes = {}
    for role, pid in pids.items():
        status = Path(f"/proc/{pid}/status").read_text()
        sizes[role] = int(status.split(field + ":")[1].split()[0])
    return sizes


def transfer(origin, upload, cancel):
    direction = "upload" if upload else "download"
    case = "cancel-" + direction if cancel else direction
    result = guest.home("alice") / case
    size = TOTAL // 2 if cancel else TOTAL
    assert not result.exists()
    with closing(guest.connect(origin)) as conn:
        if upload:
            conn.putrequest("POST", "/" + case)
            conn.putheader("Content-Length", TOTAL)
            conn.endheaders()
        else:
            conn.request("GET", "/" + case)
            response = conn.getresponse()
            assert response.status == 200 and response.length == TOTAL
        for offset in range(0, size, BLOCK):
            if upload:
                conn.send(block(offset))
            else:
                assert response.read(BLOCK) == block(offset)
            if (offset + BLOCK) % (1024 * 1024) == 0:
                time.sleep(0.004)
        if upload and not cancel:
            response = conn.getresponse()
            assert response.status == 200 and response.read() == b""
        if cancel:
            # Stop making progress while the connection is still open.
            # In particular, a buffered download must not finish at the app.
            time.sleep(0.25)
            assert not result.exists(), case
        closed = time.monotonic()
        if not upload:
            response.close()
    guest.poll(result.exists, seconds=2)
    backend = json.loads(result.read_text())
    delay = 1000 * (backend["at"] - closed)
    if cancel:
        assert 0 < backend["bytes"] < TOTAL and 0 <= delay < 2000, (case, backend, delay)
    else:
        assert backend["bytes"] == TOTAL, (case, backend)
    record("N7-" + case, clientBytes=size, backendBytes=backend["bytes"],
           cancelMs=round(delay, 3) if cancel else None)


def performance(alice, pids):
    endpoint = alice["endpoints"][0]
    origin = endpoint["url"]
    headers = {"Host": urlsplit(origin).netloc}
    direct = http.client.HTTPConnection("127.0.0.1", endpoint["backend_port"], timeout=4)
    direct.connect()
    plain = timings(direct, headers)
    proxy = timings(guest.connect(origin), headers)
    added = proxy["p95"] - plain["p95"]
    record("N7-latency-ms", direct=plain, edge=proxy, addedP95=round(added, 4))
    assert added <= 5
    before = idle(pids)
    rss = resident(pids, "VmRSS")
    for cancel in (False, True):
        for upload in (True, False):
            transfer(origin, upload, cancel)
            after = settled(pids, before)
            # Sum process high-water marks. This includes peaks between polls
            # and errs high if the edge and agent peaks did not coincide.
            peaks = resident(pids, "VmHWM")
            delta = sum(peaks.values()) - sum(rss.values())
            record("N7-usage", rssKiB=rss, peakKiB=peaks, peakAddedKiB=delta,
                   fdsBefore=before, fdsAfter=after)
            assert delta < 32 * 1024
    print("PASS N7 latency, slow transfers, cancellation and proxy resource use")


CHURN = MANIFEST + """  worker:
    command: exec /usr/bin/sleep 900
    healthcheck: |
      date +%s%N >> probes
      sleep 1
      date +%s%N >> probes
"""


def churn(done):
    project = guest.home("alice").with_name("churn")
    provision("alice", project, CHURN)

    def cli(*args):
        return json.loads(guest.run("alice", "parcela", "--json", "-C", str(project), *args))

    stops = []
    while not done.is_set():
        state = cli("up")
        assert state["ready"] and state["agent_pid"] > 1
        endpoint = state["endpoints"][0]
        assert endpoint["route"] == "published"
        # Even a separate checkout shares the saturated account's budget.
        with closing(guest.connect(endpoint["url"])) as conn:
            request(conn, "alice", 429)
            started = time.monotonic()
            stopped = cli("down", "--if-run", state["run"])
            assert not stopped["active"]
            stops.append(1000 * (time.monotonic() - started))
            request(conn, "alice", 503)
    stamps = [int(line) for line in (project / "probes").read_text().splitlines()]
    assert len(stamps) == 2 * len(stops)
    delays = [(end - start) / 1e6 for start, end in zip(stamps[::2], stamps[1::2])]
    assert min(delays) >= 1000 and len(delays) > 1, delays
    record("N6-mutations", cycles=len(stops), minProbeMs=min(delays), maxStopMs=max(stops))


def events(conn, login, path):
    conn.request("GET", path)
    response = conn.getresponse()
    assert response.status == 200, (login, path, response.status)
    assert response.readline() == f"data: {uid(login)} 0\n".encode()
    assert response.readline() == b"\n"
    return response


def monitor(response, done):
    count = 1
    while not done.is_set():
        assert response.readline() == f"data: {uid('bob')} {count}\n".encode(), count
        assert response.readline() == b"\n"
        count += 1
    return count


def saturate(login, origin):
    held = []
    for _ in range(32):
        conn = guest.connect(origin)
        held.append((conn, events(conn, login, "/hold")))
    with closing(guest.connect(origin)) as conn:
        request(conn, login, 429)
    return held


def drain(login, state, held):
    # A silently closed stream would free a slot before the requested stop.
    with closing(guest.connect(state["endpoints"][0]["url"])) as conn:
        request(conn, login, 429)
    started = time.monotonic()
    stop(login, state)
    for conn, response in held:
        try:
            assert response.read(1) == b""
        except (http.client.IncompleteRead, ConnectionError):
            pass
        response.close()
        conn.close()
    elapsed = 1000 * (time.monotonic() - started)
    record("N6-stop", account=login, streams=len(held), stopAndDrainMs=round(elapsed, 3))
    assert elapsed < 2000, elapsed


def audit(bob, origin, started):
    # Keep quota requests and CLI operations off the measured request path.
    renewals = set()
    ages = []
    denials = 0
    for i in range(60):
        time.sleep(max(0, started + i - time.monotonic()))
        if origin:
            with closing(guest.connect(origin)) as conn:
                request(conn, "alice", 429)
                denials += 1
        state = guest.cli("bob", "status")
        assert state["ready"] and state["endpoints"][0]["route"] == "published"
        assert all(state[k] == bob[k] for k in ("run", "agent_pid", "owner_pid"))
        renewals.add(state["last_renewal_ms"])
        ages.append(state["observed_ms"] - state["last_renewal_ms"])
    assert len(renewals) > 1 and max(ages) < 5000
    return {"checks": len(ages), "renewals": len(renewals), "maxAgeMs": max(ages),
            "pacedDenials": denials}


def stolen_ms():
    # Linux counts aggregate time the VM's vCPUs waited for the host.
    fields = Path("/proc/stat").read_text().splitlines()[0].split()
    return 1000 * int(fields[8]) / os.sysconf("SC_CLK_TCK")


def paced(pool, conn, bob, case, alice=None):
    origin = alice["endpoints"][0]["url"] if alice else None
    stamps = []
    samples = []
    stolen = stolen_ms()
    started = time.monotonic()
    health = pool.submit(audit, bob, origin, started)
    for i in range(600):
        time.sleep(max(0, started + i / 10 - time.monotonic()))
        at = time.monotonic()
        stamps.append(1000 * (at - started - i / 10))
        request(conn, "bob")
        samples.append(1000 * (time.monotonic() - at))
    time.sleep(max(0, started + 60 - time.monotonic()))
    latency = stats(samples)
    slowest = sorted(range(len(samples)), key=samples.__getitem__, reverse=True)[:7]
    record("N6-" + case, **latency, durationSec=round(time.monotonic() - started, 4),
           slowestMsByRequest={i + 1: round(samples[i], 3) for i in slowest},
           stolenMs=stolen_ms() - stolen,
           maxDispatchLagMs=round(max(stamps), 4), **health.result())
    return latency["p99"]


def fairness(alice, bob, pids):
    stop("alice", alice)
    stop("bob", bob)
    before = idle(pids)
    bob = start("bob")
    assert bob["agent_pid"] == pids["bob"]
    origin = bob["endpoints"][0]["url"]
    with ThreadPoolExecutor(3) as pool, closing(guest.connect(origin)) as conn, \
            closing(guest.connect(origin)) as stream:
        done = Event()
        heartbeat = pool.submit(monitor, events(stream, "bob", "/events"), done)
        try:
            for _ in range(50):
                request(conn, "bob")
            limit = 2 * paced(pool, conn, bob, "unloaded") + 10
            loaded = {}
            for case in ("quota", "quota-and-mutations"):
                alice = start("alice")
                assert alice["agent_pid"] == pids["alice"]
                held = saturate("alice", alice["endpoints"][0]["url"])
                end = Event()
                mutations = pool.submit(churn, end) if case == "quota-and-mutations" else None
                try:
                    loaded[case] = paced(pool, conn, bob, case, alice)
                finally:
                    end.set()
                if mutations:
                    mutations.result()
                drain("alice", alice, held)
                request(conn, "bob")
        finally:
            done.set()
        count = heartbeat.result()
    stop("bob", bob)
    # Reacquire every slot after teardown for each UID. No internal quota
    # counter is needed, and an erroneously reset limit also fails at #33.
    for login in guest.USERS:
        state = start(login)
        assert state["agent_pid"] == pids[login]
        drain(login, state, saturate(login, state["endpoints"][0]["url"]))
    after = settled(pids, before)
    record("N6-recovery", events=count, limitMs=limit, fdsBefore=before, fdsAfter=after)
    # Collect both loaded samples and teardown evidence even when one is slow.
    assert all(p99 < limit for p99 in loaded.values()), (loaded, limit)
    print("PASS N6 holds, denials, renewal, stop, slow worker probes and quota recovery")


@contextmanager
def hold_scan(launch, agent):
    # Mark just the guest's run.json inode. No CLI or dashboard requests
    # are in flight when the agent's next observation opens the file.
    FAN_CLASS_CONTENT, FAN_CLOEXEC, FAN_MARK_ADD, FAN_OPEN_PERM = 4, 1, 1, 0x10000
    metadata = struct.Struct("=IBBHQii")  # struct fanotify_event_metadata
    libc = ctypes.CDLL(None, use_errno=True)
    group = libc.fanotify_init(FAN_CLASS_CONTENT | FAN_CLOEXEC, os.O_RDONLY | os.O_CLOEXEC)
    if group < 0:
        raise OSError(ctypes.get_errno(), "fanotify_init")
    try:
        if libc.fanotify_mark(group, FAN_MARK_ADD, ctypes.c_uint64(FAN_OPEN_PERM), -1, os.fsencode(launch)):
            raise OSError(ctypes.get_errno(), "fanotify_mark", launch)
        assert select.select([group], [], [], 3)[0], "agent did not open run.json"
        _, version, _, _, mask, fd, pid = metadata.unpack(os.read(group, metadata.size))
        try:
            assert (version, mask, pid) == (3, FAN_OPEN_PERM, agent)
            assert os.path.samestat(os.fstat(fd), launch.stat())
            yield
        finally:
            os.close(fd)
    finally:
        # Closing the group allows outstanding opens even on test failure.
        os.close(group)


def stalled_scan(launch, healthy, active, other, origin, headers):
    def check_run(state, previous):
        assert state["ready"] and state["endpoints"][0]["route"] == "published"
        assert all(state[k] == previous[k] for k in ("run", "generation", "agent_pid", "owner_pid"))
        assert {s["name"]: s["pid"] for s in state["services"]} == {
            s["name"]: s["pid"] for s in previous["services"]}

    app = active["endpoints"][0]["url"]
    assert active["agent_pid"] == healthy["agent_pid"]
    guest.request(app)

    def dashboard():
        started = time.monotonic()
        _, data = guest.request(origin, "/api/state", headers=headers)
        times.append((time.monotonic() - started) * 1000)
        rows = {row["workspace"]: row for row in json.loads(data)["workspaces"]}
        assert rows[healthy["workspace"]]["ready"]
        return rows[active["workspace"]]

    times = []
    with hold_scan(launch, active["agent_pid"]):
        started = time.monotonic()
        renewals = set()
        ages = []
        # Stay blocked beyond a full five-second edge lease. A cached route
        # must not let the sibling pass without fresh observations.
        for tick in range(7):
            time.sleep(max(0, started + tick - time.monotonic()))
            request(other, "alice")
            row = guest.cli("alice", "status")
            check_run(row, healthy)
            renewals.add(row["last_renewal_ms"])
            ages.append(row["observed_ms"] - row["last_renewal_ms"])
            if tick >= 2:
                guest.request(app, status=503)
            if tick in (2, 5):
                slow = dashboard()
                assert slow["state"] == "uncertain" and slow["run"] == active["run"]
                assert slow["reason"].startswith("status_unavailable:")
                assert not slow["ready"] and not slow["endpoints"] and not slow["shares"]
        assert len(renewals) > 1 and max(ages) < 5000
        plan = "/api/workspaces/" + healthy["workspace"] + "/plan"
        _, data = guest.request(origin, plan, headers=headers)
        assert json.loads(data)["workspace"] == healthy["workspace"]
    check_run(guest.cli("alice", "-w", active["workspace"], "status", "--wait"), active)
    guest.request(app)
    request(other, "alice")
    assert dashboard()["ready"]
    assert max(times) < 1000, times
    record("stalled-scan", checks=len(ages), renewals=len(renewals), maxAgeMs=max(ages),
           dashboardMs=[round(t, 1) for t in times])
    print("PASS stalled run.json withdraws only its own route and recovers without restarting")


def sibling_isolation():
    # Exercise an account-wide pulse after the performance samples. A
    # blocked or damaged launch must only withdraw its own bindings.
    healthy = start("alice")
    churn = guest.home("alice").with_name("churn")
    active = json.loads(guest.run("alice", "parcela", "--json", "-C", churn, "up"))
    workspace, run = active["workspace"], active["run"]
    selector = ("-w", workspace)
    account = guest.cli("alice", "doctor")["enrollment"]
    root = Path("/var/lib/parcela/accounts", account, "state/workspaces", workspace)
    origin, headers = guest.dashboard("alice")
    api = "/api/workspaces/" + workspace + "/"
    launch = root / "run.json"
    approved = launch.read_bytes()
    before = launch.stat()

    def worker(row):
        return next(s["pid"] for s in row["services"] if s["name"] == "worker")

    old_pid = worker(active)
    assert active["ready"] and old_pid > 1
    app = active["endpoints"][0]["url"]

    def replace(data):
        staged = root / "run.test"
        with staged.open("xb") as f:
            os.fchmod(f.fileno(), 0o600)
            os.fchown(f.fileno(), before.st_uid, before.st_gid)
            f.write(data)
        staged.replace(launch)

    with closing(guest.connect(healthy["endpoints"][0]["url"])) as other:
        stalled_scan(launch, healthy, active, other, origin, headers)
        for field in ("endpoints", "binding", "boot"):
            plan = {"revision": active["revision"], "command": {
                "action": "restart", "params": {"run": run, "service": "worker"}}}
            _, approval = guest.request(origin, api + "prepare", plan, headers=headers)
            changed = json.loads(approved)
            endpoints = changed["allocation"]["endpoints"]
            if field == "endpoints":
                endpoints.clear()
            elif field == "binding":
                endpoints["web"][0]["binding"] = str(uuid4())
            else:
                changed["boot"] = str(uuid4())
            try:
                replace(json.dumps(changed).encode())
                guest.check_uncertain(guest.cli("alice", *selector, "status"), active)
                rejected = guest.cli("alice", *selector, "status", "--wait", success=False)
                assert "cleanup_uncertain" in rejected["error"]
                guest.request(origin, api + "restart", {"approval": json.loads(approval)["approval"]},
                              headers=headers, status=409)
                assert not (root / "restart.json").exists()
                guest.poll(lambda: guest.request(app, status=None)[0].status == 503)
                _, response = guest.request(origin, "/api/state", headers=headers)
                rows = {row["workspace"]: row for row in json.loads(response)["workspaces"]}
                guest.check_uncertain(rows[workspace], active)
                assert rows[workspace]["revision"] == active["revision"]
                assert rows[healthy["workspace"]]["ready"]
                request(other, "alice")
            finally:
                replace(approved)
            restored = guest.cli("alice", *selector, "status", "--wait")
            assert restored["run"] == run and worker(restored) == old_pid
            request(other, "alice")
    guest.cli("alice", *selector, "down", "--if-run", run)
    stop("alice", healthy)
    print("PASS altered endpoint set, binding or boot cannot authorize a restart or interrupt a sibling")


def main(edge):
    guest.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    record("guest", system=platform.platform(), python=platform.python_version(),
           tls=ssl.OPENSSL_VERSION, cpus=os.cpu_count(),
           memory=Path("/proc/meminfo").read_text().splitlines()[0])
    for login in guest.USERS:
        provision(login, guest.home(login), MANIFEST)
    alice = start("alice")
    bob = start("bob")
    assert alice["endpoints"][0]["url"] != bob["endpoints"][0]["url"]
    performance(alice, {"edge": edge, "alice": alice["agent_pid"]})
    fairness(alice, bob, {"edge": edge, "alice": alice["agent_pid"], "bob": bob["agent_pid"]})
    sibling_isolation()


if __name__ == "__main__":
    if (not __debug__ or os.geteuid() or "parcelavm" not in Path("/proc/cmdline").read_text().split()
            or Path(__file__) != Path("/native-budget.py") or os.getppid() <= 1):
        raise SystemExit(2)
    main(int(sys.argv[1]))
