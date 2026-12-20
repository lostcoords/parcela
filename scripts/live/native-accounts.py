"""End-to-end checks that only run under native-guest.sh in a fresh KVM guest."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import http.client
import json
import os
from pathlib import Path
import pwd
import signal
import socket
import ssl
import subprocess
import time
from urllib.parse import urlsplit
from uuid import UUID, uuid4

CHECKOUT = "sample"
PORT = 32443
USERS = ["alice", "bob"]
MANIFEST = """version: 1
project: sample
readiness_timeout_seconds: 8
ports: [cache]
hooks:
  setup:
    command: 'id -u >> setup-count'
services:
  web:
    command: exec /usr/bin/python -u /native-app.py
    http: {healthcheck: /}
  worker:
    command: exec /usr/bin/sleep 900
"""


def home(login):
    return Path("/home") / login / CHECKOUT


def run(login, *command, success=True):
    proc = subprocess.run(["setpriv", "--reuid=" + login, "--regid=" + login, "--init-groups",
                           "env", "HOME=/home/" + login, "USER=" + login, *command],
                          capture_output=True, timeout=32, text=True)
    if (proc.returncode == 0) != success:
        raise AssertionError((command, proc.returncode, proc.stdout[:1200], proc.stderr[:1200]))
    return proc.stdout if success else proc.stderr


def cli(login, *command, success=True):
    selector = [] if "-w" in command or "-C" in command else ["-C", str(home(login))]
    return json.loads(run(login, "parcela", "--json", *selector, *command, success=success))


def poll(probe, seconds=12):
    deadline = time.monotonic() + seconds
    while True:
        try:
            result = probe()
            if result:
                return result
        except (OSError, http.client.HTTPException):
            pass
        if time.monotonic() > deadline:
            raise AssertionError(f"Timeout in {probe}")
        time.sleep(0.12)


def connect(origin, ipv6=False):
    url = urlsplit(origin)
    assert url.scheme == "https" and url.port in (None, PORT) and url.hostname.endswith(".localhost")
    s = socket.create_connection(("::1" if ipv6 else "127.0.0.1", url.port or 443), timeout=4)
    sock = TRUST.wrap_socket(s, server_hostname=url.hostname)
    assert sock.getpeercert()["subjectAltName"] == (("DNS", url.hostname),)
    conn = http.client.HTTPConnection(url.netloc, timeout=4)
    conn.sock = sock
    return conn


def request(origin, path="/", payload=None, *, status=200, ipv6=False, headers=None):
    conn = connect(origin, ipv6)
    try:
        conn.request("GET" if payload is None else "POST", path, None if payload is None else json.dumps(payload),
                     headers or {})
        response = conn.getresponse()
        data = response.read()
        assert status is None or response.status == status, (path, response.status, status, data[:180])
        return response, data
    finally:
        conn.close()


def check_app(login, value, ipv6=False):
    assert value["ready"] and value["active"] and value["application_ready"] and not value["shares"]
    (ep,) = value["endpoints"]
    assert ep["transport"] == "loopback" and ep["route"] == "published"
    headers = {"Cookie": "__Host-parcela-session=private; ordinary=yes", "X-Forwarded-Proto": "spoof"}
    response, body = request(ep["url"], "/%61?x=b%20d", headers=headers, ipv6=ipv6)
    details = json.loads(body)
    uid = pwd.getpwnam(login).pw_uid
    assert details["uid"] == uid and details["url"] == ep["url"] and details["path"] == "/%61?x=b%20d"
    assert details["host"] == urlsplit(ep["url"]).netloc and details["forwarded"] == "https"
    assert details["cookies"] == "ordinary=yes"
    assert response.headers.get_all("Set-Cookie") == ["app=kept; Secure; HttpOnly; Path=/"]
    assert (home(login) / "setup-count").read_text().splitlines() == [str(uid)]
    assert Path("/proc", str(value["agent_pid"])).stat().st_uid == uid
    assert Path("/proc", str(value["owner_pid"])).stat().st_uid == uid
    assert all(Path("/proc", str(s["pid"])).stat().st_uid == uid for s in value["services"] if s["pid"])
    return details["pid"]


def check_uncertain(row, active):
    assert row["workspace"] == active["workspace"] and row["run"] == active["run"]
    assert row["active"] and row["state"] == "uncertain", row
    assert not row["ready"] and not row["application_ready"]
    assert not row["endpoints"] and not row["shares"]
    assert row["reason"].startswith("cleanup_uncertain:")
    assert "inspect" in row["next"].lower() and " down" not in row["next"]
    assert f'parcela -w {active["workspace"]} unshare --if-run {active["run"]}' in row["next"]


def dashboard(login):
    launch = cli(login, "ui")["launch"]
    origin, ticket = launch.split("/#login=")
    assert len(ticket) == 64
    response, content = request(origin, headers={"Sec-Fetch-Site":"none"})
    assert b"location.hash" in content and ticket.encode() not in content
    assert "no-store" in response.getheader("Cache-Control")
    assert "frame-ancestors 'none'" in response.getheader("Content-Security-Policy")
    headers = {"Origin": origin, "Sec-Fetch-Site": "same-origin", "Content-Type": "application/json",
               "X-CSRF-Token": "login"}
    request(origin, "/api/state", status=403)
    request(origin, "/api/state", headers=headers, status=401)
    request(origin, "/api/login", {"ticket": ticket}, headers={**headers, "Origin": "https://evil.localhost"}, status=403)
    response, _ = request(origin, "/api/login", {"ticket": ticket}, headers=headers)
    request(origin, "/api/login", {"ticket": ticket}, headers=headers, status=401)
    cookie = response.getheader("set-cookie")
    assert all(item in cookie for item in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"])
    headers["Cookie"] = cookie.split(";")[0]
    for site in [None, "same-site", "cross-site"]:
        response, landing = request(origin, headers={"Cookie": headers["Cookie"], **({"Sec-Fetch-Site":site} if site else {})})
        assert b"Continue to your dashboard" in landing and b"<script" not in landing and b"app.js" not in landing
        assert "no-store" in response.getheader("Cache-Control") and not response.getheader("Set-Cookie")
    _, data = request(origin, "/api/state", headers=headers)
    state = json.loads(data)
    assert state["account"]["login"] == login
    assert any(w["path"] == str(home(login)) for w in state["workspaces"])
    assert all(Path(w["path"]).is_relative_to(home(login).parent) for w in state["workspaces"])
    request(origin, "/api/logout", {}, headers=headers, status=403)
    headers["X-CSRF-Token"] = state["csrf"]
    return origin, headers


def prepare_action(origin, headers, path, revision, action, params, status=200):
    _, reply = request(origin, path + "/prepare",
                       {"revision": revision, "command": {"action": action, "params": params}},
                       headers=headers, status=status)
    if status == 200:
        review = json.loads(reply)
        assert review["expires_in"] == 120
        return {"approval": review["approval"]}


def reservations(origin, headers):
    response, data = request(origin, "/api/reservations", headers=headers)
    assert "no-store" in response.getheader("Cache-Control")
    inventory = json.loads(data)
    assert set(inventory) == {"hostnames"}
    return inventory["hostnames"]


def interrupted_retirement(account):
    import sqlite3

    project = home("alice").with_name("retirement")
    run("alice", "mkdir", "-m", "700", project)
    manifest = project / "parcela.yaml"
    run("alice", "touch", manifest)
    document = MANIFEST.replace("project: sample", "project: retirement")
    baseline = cli("alice", "doctor")["usage"]["names"]
    origin, headers = dashboard("alice")
    # A historical service and the last run's service must both be reviewed.
    urls = set()
    for service in ("legacy", "web"):
        manifest.write_text(document.replace("  web:", f"  {service}:"))
        active = cli("alice", "-C", project, "up")
        url = active["endpoints"][0]["url"]
        if service == "web":
            legacy, = urls
            assert set(reservations(origin, headers)[active["workspace"]]) == {
                urlsplit(legacy).hostname, urlsplit(url).hostname}
            navigation = {"Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document"}
            response, page = request(legacy, "/private?do-not-copy", status=503, headers=navigation)
            assert response.getheader("Referrer-Policy") == "no-referrer"
            assert b"noopener noreferrer" in page and origin.encode() in page
            assert b"private" not in page and b"do-not-copy" not in page
            assert json.loads(request(url)[1])["url"] == url
        urls.add(url)
        stopped = cli("alice", "-w", active["workspace"], "down", "--if-run", active["run"])
    assert len(urls) == 2 and cli("alice", "doctor")["usage"]["names"] == baseline + 2
    workspace = stopped["workspace"]
    path = "/api/workspaces/" + workspace
    assert set(reservations(origin, headers)[workspace]) == {urlsplit(url).hostname for url in urls}

    def approve(record, action="retire", **params):
        return prepare_action(origin, headers, path, record["revision"], action,
                              {"digest": record["digest"], **params})

    review = json.loads(request(origin, path + "/retirement", headers=headers)[1])
    assert review["workspace"] == workspace and review["revision"] == stopped["revision"]
    assert sorted(review["local_urls"]) == sorted(urls) and review["names_retired"] is False
    marker = Path(review["resource"]["data"]) / "original-setup"
    count = project / "setup-count"
    first_setup = count.read_text()
    assert len(first_setup.splitlines()) == 1
    run("alice", "cp", count, marker)
    confirmed, stale = approve(review), approve(review)
    stale_up = approve(json.loads(request(origin, path + "/plan", headers=headers)[1]), "up")

    # Only the final local write fails. The durable intent and the edge's
    # retirement must both have committed before this trigger can fire.
    with closing(sqlite3.connect(account / "workspaces.sqlite3", isolation_level=None)) as db:
        db.execute(f"""CREATE TRIGGER interrupt_retirement BEFORE UPDATE OF retired ON checkouts
                       WHEN OLD.id = '{UUID(workspace)}' AND OLD.retiring = 1 AND OLD.retired = 0
                            AND NEW.retiring = 0 AND NEW.retired = 1
                       BEGIN SELECT RAISE(ABORT, 'interrupted retirement'); END""")
        try:
            request(origin, path + "/retire", confirmed, headers=headers, status=409)
        finally:
            db.execute("DROP TRIGGER interrupt_retirement")
    assert cli("alice", "doctor")["usage"]["names"] == baseline
    assert workspace not in reservations(origin, headers)
    request(origin, path + "/retire", stale, headers=headers, status=409)
    request(origin, path + "/up", stale_up, headers=headers, status=409)

    def check_pending(row):
        assert row["workspace"] == workspace and row["path"] == str(project), row
        assert row["revision"] == review["revision"] + 1
        assert row["state"] == "stopped" and not row["active"] and not row["ready"]
        assert row["reason"] == "retirement_pending" and "dashboard" in row["next"].lower(), row

    pending = cli("alice", "-w", workspace, "status")
    check_pending(pending)
    os.kill(pending["agent_pid"], signal.SIGKILL)
    for selector in (("-C", project), ("-w", workspace)):
        restored = cli("alice", *selector, "status")
        assert restored["agent_pid"] != pending["agent_pid"]
        check_pending(restored)
        denied = cli("alice", *selector, "up", success=False)
        assert "retirement_pending" in denied["error"], denied

    origin, headers = dashboard("alice")
    state = json.loads(request(origin, "/api/state", headers=headers)[1])
    row, = [w for w in state["workspaces"] if w["path"] == str(project)]
    check_pending(row)
    refreshed = json.loads(request(origin, path + "/retirement", headers=headers)[1])
    assert refreshed["workspace"] == workspace and refreshed["revision"] == pending["revision"]
    assert refreshed["source"] == str(project) and refreshed["resource"] == review["resource"]
    assert refreshed["local_urls"] == review["local_urls"] and refreshed["names_retired"] is True
    assert workspace not in reservations(origin, headers)
    assert refreshed["digest"] != review["digest"]
    _, result = request(origin, path + "/retire", approve(refreshed), headers=headers)
    assert json.loads(result)["retired"] == workspace
    assert "unknown_workspace" in cli("alice", "-w", workspace, "status", success=False)["error"]

    # A new registration still needs its own explicit retained-data decision.
    denied = cli("alice", "-C", project, "up", success=False)
    assert "retained_data" in denied["error"], denied
    replacement = cli("alice", "-C", project, "status")
    assert replacement["workspace"] != workspace and not replacement["active"]
    path = "/api/workspaces/" + replacement["workspace"]
    plan = json.loads(request(origin, path + "/plan", headers=headers)[1])
    retained, = plan["data"]["retained"]
    assert retained["id"] == workspace and retained["data"] == str(marker.parent)
    fresh = approve(plan, "fresh", review=plan["data"]["retention_review"])
    request(origin, path + "/fresh", fresh, headers=headers)
    reserved = json.loads(request(origin, path + "/plan", headers=headers)[1])
    new_data = Path(reserved["data"]["resource"]["data"])
    assert new_data != marker.parent and not list(new_data.iterdir())
    assert count.read_text() == marker.read_text() == first_setup
    active = cli("alice", "-C", project, "up")
    url = active["endpoints"][0]["url"]
    assert active["workspace"] == replacement["workspace"] and url not in urls
    assert json.loads(request(url)[1])["url"] == url
    assert cli("alice", "-w", active["workspace"], "down", "--if-run", active["run"])["state"] == "stopped"
    assert manifest.read_text() == document and marker.read_text() == first_setup
    assert count.read_text() == first_setup * 2
    print("PASS interrupted retirement survives agent replacement, retires all names and preserves source and data", flush=True)


def damaged_workspace(active, runtime, peer):
    origin, headers = dashboard("alice")
    path = "/api/workspaces/" + active["workspace"]
    stop = {"revision": active["revision"], "command": {"action": "down", "params": {"run": active["run"]}}}
    _, pending = request(origin, path + "/prepare", stop, headers=headers)

    def check(damaged, healthy):
        bare = json.loads(run("alice", "parcela", "--json", "status"))
        _, state = request(origin, "/api/state", headers=headers)
        for rows in (bare, json.loads(state)["workspaces"]):
            items = {w["workspace"]: w for w in rows}
            bad = items[damaged["workspace"]]
            if damaged["active"]:
                check_uncertain(bad, damaged)
            else:
                assert bad["state"] == "uncertain" and not bad["active"] and not bad["run"]
            assert bad["revision"] == damaged["revision"] and bad["path"] == damaged["path"]
            assert not any(bad.get(k) for k in ["owner_pid", "services", "ports", "generation"])
            assert len(bad["reason"]) < 128 and "PRIVATE_" not in json.dumps(bad)
            good = items[healthy["workspace"]]
            assert good["state"] == healthy["state"] and good["run"] == healthy["run"]

    launch = runtime / "run.json"
    saved = runtime / "run.saved"
    launch.rename(saved)
    try:
        # An unknown field would echo arbitrary record contents in a raw
        # decoder error. Also exercise the private file permission check.
        malformed = json.dumps({"PRIVATE_" * 1000: None})
        run("alice", "sh", "-c", 'umask 077; printf "%s" "$1" > "$2"', "sh", malformed, launch)
        for mode in (0o600, 0):
            launch.chmod(mode)
            check(active, peer)
        launch.chmod(0o600)
        request(origin, path + "/prepare", stop, status=409, headers=headers)
        request(origin, path + "/down", {"approval": json.loads(pending)["approval"]},
                status=409, headers=headers)
        for action in [("up",), ("status", "--wait"), ("down", "--if-run", active["run"])]:
            error = cli("alice", *action, success=False)["error"]
            assert "cleanup_uncertain" in error and "PRIVATE_" not in error
        check(active, peer)
        assert launch.read_text() == malformed and not (runtime / "stop.json").exists()
    finally:
        saved.rename(launch)
    restored = cli("alice", "status", "--wait")
    assert restored["owner_pid"] == active["owner_pid"] and restored["run"] == active["run"]

    # A syntactically valid supervisor record can still contain a service
    # list that a dashboard cannot render. Pause writes while checking it.
    _, pending = request(origin, path + "/prepare", stop, headers=headers)
    owner = restored["owner_pid"]
    os.kill(owner, signal.SIGSTOP)
    try:
        poll(lambda: "State:\tT" in Path("/proc", str(owner), "status").read_text())
        report = runtime / "owner.json"
        original = report.read_bytes()
        broken = json.loads(original)
        broken["processes"]["services"] = "PRIVATE_BAD_SHAPE"
        try:
            report.write_text(json.dumps(broken))
            check(restored, peer)

            # The supervisor's own uncertain phase must also prevent a stale
            # dashboard approval or the CLI from recording a stop.
            uncertain = json.loads(original)
            uncertain.update(phase="uncertain", error="PRIVATE_SAVED_DETAILS")
            report.write_text(json.dumps(uncertain))
            checkout = home("alice")
            moved = checkout.with_name("hidden-during-inspection")
            checkout.rename(moved)
            try:
                target = ("-w", restored["workspace"])
                exact = ("--if-run", restored["run"])
                check_uncertain(cli("alice", *target, "status"), restored)
                request(origin, path + "/down", {"approval": json.loads(pending)["approval"]},
                        status=409, headers=headers)
                error = cli("alice", *target, "down", *exact, success=False)["error"]
                assert "cleanup_uncertain" in error and not (runtime / "stop.json").exists()
                check(restored, peer)
                check_uncertain(cli("alice", *target, "unshare", *exact), restored)
            finally:
                moved.rename(checkout)
        finally:
            report.write_bytes(original)
    finally:
        os.kill(owner, signal.SIGCONT)
    restored = cli("alice", "status", "--wait")
    assert restored["owner_pid"] == owner

    # This installation allows only one live run. Damage the stopped peer's
    # history and restart the healthy run's worker through the dashboard.
    report = Path(peer["environment_file"]).parent / "owner.json"
    assert not report.exists()
    run("alice", "sh", "-c", 'umask 077; printf "%s" "$1" > "$2"', "sh", malformed, report)
    try:
        check(peer, restored)
        error = cli("alice", "-w", peer["workspace"], "up", success=False)["error"]
        assert "cleanup_uncertain" in error and report.read_text() == malformed
        _, approval = request(origin, path + "/prepare",
                              {"revision": restored["revision"], "command": {"action": "restart",
                               "params": {"run": restored["run"], "service": "worker"}}}, headers=headers)
        _, response = request(origin, path + "/restart",
                              {"approval": json.loads(approval)["approval"]}, headers=headers)
        worker = next(s for s in restored["services"] if s["name"] == "worker")
        assert json.loads(response)["pid"] != worker["pid"]
        assert cli("alice", "status", "--wait")["run"] == restored["run"]
    finally:
        report.unlink()


def stopped_service_record(stopped, peer):
    origin, headers = dashboard("alice")
    report = Path(stopped["environment_file"]).parent / "owner.json"
    original = report.read_bytes()
    try:
        for field in ("extra", "name", "status"):
            # One saved service used to fill the entire 256 KiB CLI frame.
            broken = json.loads(original)
            broken["processes"]["services"][0][field] = "PRIVATE_" + "x" * (270 * 1024)
            report.write_text(json.dumps(broken))
            bare = json.loads(run("alice", "parcela", "--json", "status"))
            _, state = request(origin, "/api/state", headers=headers)
            for rows in (bare, json.loads(state)["workspaces"]):
                items = {w["workspace"]: w for w in rows}
                bad = items[stopped["workspace"]]
                assert bad["state"] == "uncertain" and not bad["active"] and not bad["services"]
                assert "PRIVATE_" not in json.dumps(bad) and len(bad["reason"]) < 128
                assert items[peer["workspace"]]["state"] == "stopped"
        # Large valid lists are a presentation limit, not a lost run identity.
        large = json.loads(original)
        row = large["processes"]["services"][0]
        large["processes"]["services"] = [dict(row, name=f"worker-{i}") for i in range(3000)]
        report.write_text(json.dumps(large))
        limited = cli("alice", "status")
        assert limited["state"] == "stopped" and limited["run"] == stopped["run"]
        assert not limited["services"] and limited["reason"].startswith("status_details_omitted")
    finally:
        report.write_bytes(original)


def check_readiness_timeout(manifest, origin, headers):
    manifest.write_text(MANIFEST.replace("healthcheck: /", "healthcheck: '/readiness-denied?key=PRIVATE_query'"))
    waiting = "web: readiness check returned HTTP 403 (expected 2xx)"
    failure = "readiness_timeout: " + waiting

    def dashboard_status():
        _, data = request(origin, "/api/state", headers=headers)
        return next(row for row in json.loads(data)["workspaces"] if row["path"] == str(home("alice")))

    with ThreadPoolExecutor(max_workers=1) as pool:
        launch = pool.submit(cli, "alice", "up", success=False)
        poll(lambda: cli("alice", "status")["waiting"] == [waiting])
        for row in (cli("alice", "status"), dashboard_status()):
            assert row["state"] == "starting" and row["waiting"] == [waiting], row
            assert not row["ready"] and row["endpoints"][0]["route"] != "published"
            assert "PRIVATE_" not in json.dumps(row)
        assert waiting in run("alice", "parcela", "-C", home("alice"), "status")
        assert launch.result()["error"] == failure
    poll(lambda: not cli("alice", "status")["active"])
    for row in (cli("alice", "status"), dashboard_status()):
        assert row["state"] == "failed" and row["reason"] == failure, row
        assert not row["waiting"] and "PRIVATE_" not in json.dumps(row)


def exercise():
    for login in USERS:
        user = pwd.getpwnam(login)
        project = home(login)
        project.mkdir(mode=0o700)
        (project / "parcela.yaml").write_text(MANIFEST)
        for path in [project, project / "parcela.yaml"]:
            os.chown(path, user.pw_uid, user.pw_gid)
        diagnosis = cli(login, "doctor")
        assert diagnosis["agent"] == "not_running" and diagnosis["edge"] == "reachable"
    with ThreadPoolExecutor(2) as pool:
        a, b = pool.map(lambda login: cli(login, "up"), USERS)
    assert a["workspace"] != b["workspace"] and a["run"] != b["run"]
    assert a["endpoints"][0]["url"] != b["endpoints"][0]["url"]
    ports = [value["endpoints"][0]["backend_port"] for value in [a, b]] + [v["ports"]["cache"] for v in [a, b]]
    assert len(set(ports)) == 4
    apid, bpid = check_app("alice", a), check_app("bob", b, ipv6=True)
    assert cli("alice", "up")["run"] == a["run"]
    assert cli("alice", "status", "--wait")["owner_pid"] == a["owner_pid"]
    assert "Ready for integration tests" in cli("alice", "logs", "web")["web"]
    assert "run_changed" in cli("alice", "down", "--if-run", str(uuid4()), success=False)["error"]
    assert "unknown_workspace" in cli("alice", "-w", b["workspace"], "status", success=False)["error"]
    print("PASS simultaneous accounts, distinct leases, exact verified TLS, process ownership and app cookie isolation", flush=True)
    origin, headers = dashboard("alice")
    other, bob = dashboard("bob")
    request(other, "/api/state", headers={**headers, "Origin": other}, status=401)
    request(other, "/api/reservations", headers={**headers, "Origin": other}, status=401)
    for root, session, active in [(origin, headers, a), (other, bob, b)]:
        assert reservations(root, session) == {active["workspace"]: [active["endpoints"][0]["hostname"]]}
    request(other, "/api/logout", {}, headers=bob)
    request(other, "/api/state", headers=bob, status=401)
    path = "/api/workspaces/" + a["workspace"]
    _, data = request(origin, path + "/plan", headers=headers)
    plan = json.loads(data)
    assert plan["workspace"] == a["workspace"] and len(plan["digest"]) == 64
    def prepare(action, params, status=200, auth=None):
        return prepare_action(origin, auth if auth is not None else headers, path,
                              cli("alice", "status")["revision"], action, params, status)

    prepare("down", {"run": str(uuid4())}, 409)
    prepare("down", {"run": a["run"], "another": "value"}, 409)
    prepare("down", {"run": a["run"]}, 403, {**headers, "Sec-Fetch-Site": "same-site"})
    print("PASS single-use login, CSRF, cookie expiry on logout, account separation and stale action rejection", flush=True)
    worker = next(s["pid"] for s in a["services"] if s["name"] == "worker")
    prepare("restart", {"run": str(uuid4()), "service": "web"}, 409)
    second_origin,second = dashboard("alice")
    assert second_origin == origin
    stale = prepare("down", {"run":a["run"]}, auth=second)
    restart = prepare("restart", {"run":a["run"], "service":"web"})
    request(origin, path + "/restart", restart, headers=second,status=409)
    request(origin, path + "/down", restart, headers=headers,status=409)
    held=connect(a["endpoints"][0]["url"])
    held.request("GET","/events")
    events=held.getresponse()
    assert events.readline().startswith(b"data:")
    request(origin, path + "/restart", restart, headers=headers)
    # No polling or backoff between acknowledgement and the first request.
    _,first_reply=request(a["endpoints"][0]["url"])
    assert json.loads(first_reply)["pid"] != apid
    try:
        assert len(events.read(1<<16))<8192
    except (OSError,http.client.IncompleteRead):
        pass
    held.close()
    request(origin, path + "/restart", restart, headers=headers,status=409)
    request(origin, path + "/down", stale, headers=second,status=409)
    print("PASS confirmations bind session, action and workspace revision, deny replays and drain the old stream",flush=True)
    a = cli("alice", "status", "--wait")
    replaced = check_app("alice", a)
    assert replaced != apid and not Path("/proc", str(apid)).exists()
    assert next(s["pid"] for s in a["services"] if s["name"] == "worker") == worker
    apid = replaced
    print("PASS run-bound, durable service replacement preserves the worker, origin, data and leases", flush=True)
    for key in ["agent_pid", "owner_pid"]:
        os.kill(a[key], signal.SIGKILL)
        updated = cli("alice", "status", "--wait")
        assert updated[key] != a[key] and updated["run"] == a["run"]
        assert check_app("alice", updated) == apid
        assert check_app("bob", b) == bpid
        a = updated
    request(origin, "/api/state", headers=headers, status=401)
    print("PASS agent and owner replacement retained verified running services and dropped the old dashboard session", flush=True)
    current=cli("alice","doctor")
    assert current["protocol"] == 10
    enrollment=current["enrollment"]
    # Earlier protocols used the same account mutation envelope.
    # Reject a perfectly valid, run-pinned stop from an old writer.
    run("alice","python","-c", """
import json, socket, struct, sys
enrollment, workspace, run = sys.argv[1:]
frame = json.dumps({"protocol":8,"enrollment":enrollment,
                    "command":{"Down":[{"id":workspace},run]}}).encode()
with socket.socket(socket.AF_UNIX) as control:
    control.settimeout(3)
    control.connect(f"/run/parcela/{enrollment}/cli.sock")
    control.sendall(struct.pack("!I",len(frame))+frame)
    with control.makefile("rb") as reader:
        size, = struct.unpack("!I",reader.read(4))
        reply = json.loads(reader.read(size))
        assert "incompatible_agent" in reply["Err"],reply
""",enrollment,a["workspace"],a["run"])
    assert check_app("alice",cli("alice","status"))==apid
    print("PASS previous IPC protocol cannot submit an otherwise valid stop",flush=True)
    account = Path("/var/lib/parcela/accounts") / enrollment / "state"
    runtime = account / "workspaces" / a["workspace"]
    run("bob", "cat", str(account / "workspaces.sqlite3"), success=False)
    run("bob", "cat", str(runtime / "run.json"), success=False)
    with (runtime / "log/processes/web.log").open("ab") as log:
        log.write(b"\n" + b"x"*400000)
    lines = cli("alice", "logs", "-n", "1", "web")["web"]
    assert "truncated" in lines[0] and len(lines[-1]) <= 32768
    # A live supervisor keeps writing Ready while its launch record is gone.
    # Its heartbeat alone cannot identify a usable endpoint.
    launch = runtime / "run.json"
    saved = runtime / "run.saved"
    launch.rename(saved)
    try:
        checkpoint = cli("alice", "status")["observed_ms"]
        poll(lambda: json.loads((runtime / "owner.json").read_text())["observed"] > checkpoint)
        check_uncertain(cli("alice", "status"), a)
        for action in [("up",), ("status", "--wait")]:
            assert "cleanup_uncertain" in cli("alice", *action, success=False)["error"]
    finally:
        saved.rename(launch)
    restored = cli("alice", "status", "--wait")
    assert restored["owner_pid"] == a["owner_pid"] and check_app("alice", restored) == apid
    for name in ("owner.json","run.json"):
        previous = a["owner_pid"]
        os.kill(previous,signal.SIGSTOP)
        original = runtime / name
        hidden = original.with_suffix(".saved")
        original.rename(hidden)
        os.kill(previous, signal.SIGKILL)
        try:
            time.sleep(1.35)
            check_uncertain(cli("alice", "status"), a)
            assert Path("/proc", str(apid)).exists()
            assert not cli("alice", "up", success=False).get("ready")
        finally:
            hidden.rename(original)
        a = cli("alice", "status", "--wait")
        assert a["owner_pid"] != previous and check_app("alice", a) == apid
    print("PASS missing run or supervisor evidence quarantines leases, logs are private and bounded", flush=True)
    # Boot a second staged artifact. ELF ignores this fixture trailer but
    # the installer must still recognize a distinct image and new inode.
    stage="/opt/parcela/staging/parcela"
    with open(stage, "ab") as f:
        f.write(b"parcela-install-reconciliation-fixture")
    def denied(*command):
        attempt=subprocess.run(command,capture_output=True,text=True,timeout=16)
        assert attempt.returncode and "stop all affected runs" in attempt.stderr, (command,attempt.stderr[-500:])
        assert not Path("/var/lib/parcela/prepare-fence.json").exists()
        return attempt.stderr

    for args, owners in [
        (["uninstall"], ["alice", "bob"]),
        (["install", "--disable", "alice"], ["alice"]),
        (["install", "--disable", "bob"], ["bob"]),
    ]:
        conflict = json.loads(denied("parcela", "--json", *args, "--plan"))
        assert conflict["blocking_accounts"] == owners and not conflict["unknown_active_accounts"]
        assert "parcela status" in conflict["error"]
        preview = conflict["preview"]
        assert preview["plan"] and preview["operation"] == args[0]
        assert preview["services"] and preview["files"]
        assert not any(row["workspace"] in json.dumps(conflict) for row in (a, b))
    assert "alice, bob" in denied("parcela","uninstall","--plan")
    denied(stage,"install")
    os.kill(a["owner_pid"],signal.SIGSTOP)
    try:
        denied("parcela","uninstall")
        denied("parcela","install","--disable","alice")
        assert check_app("bob",b)==bpid
    finally:
        os.kill(a["owner_pid"],signal.SIGCONT)
    assert check_app("alice",cli("alice","status","--wait"))==apid
    print("PASS a running or frozen owner blocks removal, upgrade and disable before mutation",flush=True)
    # The just-acknowledged route is still within its lease. It must not
    # satisfy another wait if the owner stops sending heartbeats now.
    with ThreadPoolExecutor() as pool:
        os.kill(a["owner_pid"], signal.SIGSTOP)
        try:
            waiting = pool.submit(cli, "alice", "status", "--wait")
            time.sleep(0.25)
            assert not waiting.done(), "wait accepted a pre-suspension heartbeat"
            assert check_app("bob", b) == bpid
        finally:
            os.kill(a["owner_pid"], signal.SIGCONT)
        assert check_app("alice", waiting.result()) == apid
    for signal_target in ["owner_pid","agent_pid"]:
        suspended=a[signal_target]
        started=time.monotonic()
        os.kill(suspended,signal.SIGSTOP)
        try:
            poll(lambda:request(a["endpoints"][0]["url"],status=None)[0].status==503,seconds=6)
            assert time.monotonic()-started <= 6.1
            if signal_target == "agent_pid":
                before = time.monotonic()
                with ThreadPoolExecutor() as pool:
                    failure = pool.submit(cli, "alice", "status", success=False)
                    doctor = cli("alice", "doctor")
                    assert doctor["edge"] == "reachable" and doctor["agent"] == "unresponsive", doctor
                    assert "agent_unresponsive" in failure.result()["error"]
                assert time.monotonic()-before < 6
            assert check_app("bob",b)==bpid
        finally:
            os.kill(suspended,signal.SIGCONT)
        assert check_app("alice",cli("alice","status","--wait"))==apid
    print("PASS frozen agent and supervisor lose visibility within six seconds and resume on fresh proof",flush=True)
    # A ready workspace at the run quota must leave setup untouched on denial.
    alt = home("alice").parent / "other"
    run("alice", "mkdir", "-m", "700", str(alt))
    run("alice", "cp", str(home("alice") / "parcela.yaml"), str(alt))
    error = run("alice", "parcela", "--json", "-C", str(alt), "up", success=False)
    assert json.loads(error)["error"] == "run_quota_exceeded", error
    assert not (alt / "setup-count").exists()
    assert check_app("alice", a) == apid
    peer = json.loads(run("alice", "parcela", "--json", "-C", alt, "status"))
    damaged_workspace(a, runtime, peer)
    print("PASS run quota denial skips setup, damaged history stays isolated in CLI and dashboard, healthy peer remains manageable", flush=True)
    def unit_pid(unit):
        return int(subprocess.check_output(["systemctl", "show", "-P", "MainPID", "parcela-" + unit]))
    edge = unit_pid("edge")
    os.kill(edge,signal.SIGSTOP)
    try:
        diagnosis=cli("alice","doctor")
        assert diagnosis["agent"]=="reachable" and diagnosis["edge"]=="unavailable",diagnosis
    finally:
        os.kill(edge,signal.SIGCONT)
    print("PASS bounded account CLI waits and non-mutating probes distinguish frozen agents and edges",flush=True)
    for unit in ("issuer", "edge"):
        old = unit_pid(unit)
        assert old > 1
        os.kill(old, signal.SIGKILL)
        poll(lambda: unit_pid(unit) not in (0, old))
        for login, expected in zip(USERS, [apid, bpid]):
            state = cli(login, "status", "--wait")
            assert check_app(login, state) == expected
    print("PASS issuer and edge systemd restarts revalidate both accounts without restarting project commands", flush=True)
    subprocess.run(["systemctl", "stop", "parcela-edge", "parcela-https.socket"], check=True)
    poll(lambda: cli("alice", "status")["reason"] == "edge_unavailable")
    # Neither Prepare nor Finish can reach the edge. Waiting on this intent
    # must end while offline, without discarding it or ever starting setup.
    selected = ("-w", peer["workspace"])
    assert "error" in cli("alice", *selected, "up", success=False)
    pending = cli("alice", *selected, "status")
    assert pending["active"] and pending["run"] and not pending["owner_pid"]
    assert pending["state"] == "unavailable" and pending["reason"] == "preparation_pending"
    assert not pending["endpoints"] and not pending["ready"]
    assert "parcela doctor" in pending["next"] and f'parcela -w {pending["workspace"]} status' in pending["next"]
    assert "logs" not in pending["next"] and " down" not in pending["next"]
    before = time.monotonic()
    error = cli("alice", *selected, "status", "--wait", success=False)["error"]
    assert "preparation_pending" in error and time.monotonic() - before < 18, error
    assert cli("alice", *selected, "status")["run"] == pending["run"]
    assert not (alt / "setup-count").exists()
    os.kill(a["owner_pid"], signal.SIGKILL)
    stopped = cli("alice", "down", "--if-run", a["run"])
    assert stopped["state"] == "stopped" and stopped["release_pending"]
    assert not Path("/proc", str(apid)).exists()
    subprocess.run(["systemctl", "start", "parcela-https.socket", "parcela-edge"], check=True)
    poll(lambda: not cli("alice", "status")["active"])
    poll(lambda: not cli("alice", *selected, "status")["active"])
    assert not (alt / "setup-count").exists()
    assert check_app("bob", cli("bob", "status", "--wait")) == bpid
    print("PASS offline waits are bounded, local stop and recovery release both intents after reconnection without replaying setup", flush=True)
    a = cli("alice", "up")
    apid = check_app("alice", a)
    for login, value in zip(USERS, [a, b]):
        assert cli(login, "down", "--if-run", value["run"])["state"] == "stopped"
        poll(lambda: not cli(login, "status")["active"])
        stopped = value["endpoints"][0]["url"]
        _, empty = request(stopped, status=503)
        assert not empty
        navigation = {"Sec-Fetch-Mode":"navigate","Sec-Fetch-Dest":"document"}
        response, page = request(stopped, "/secret?do-not-copy", status=503, headers=navigation)
        assert b"parcela ui" in page and b"secret" not in page and b"do-not-copy" not in page
        assert b"<script" not in page and b"noopener noreferrer" in page
        assert (origin if login == "alice" else other).encode() in page
        assert "no-store" in response.getheader("Cache-Control")
        _, empty = request(stopped, "/_parcela/unavailable", status=503, headers=navigation)
        assert not empty
    assert not Path("/proc", str(apid)).exists() and not Path("/proc", str(bpid)).exists()
    stopped_service_record(cli("alice", "status"), peer)
    print("PASS explicit stop withdraws both routes and releases ownership, oversized service records stay isolated", flush=True)
    manifest=home("alice")/"parcela.yaml"
    manifest.write_text(MANIFEST.replace("    http:", "    stop: 'echo done >> web-stops'\n    http:")+
                        "    stop: 'echo stop >> worker-stops; test -e permit-cleanup && sleep 2.2'\n")
    failed=cli("alice","up")
    error=cli("alice","down",success=False)
    assert "cleanup_failed" in error["error"],error
    report=cli("alice","status")
    assert report["active"] and report["cleanup_failed"] and report["run"]==failed["run"]
    cli("alice","up",success=False)
    cli("alice","down",success=False)
    cli("alice","down","--if-run",str(uuid4()),success=False)
    run("alice","touch",str(home("alice")/"permit-cleanup"))
    retry=cli("alice","down","--if-run",failed["run"])
    assert retry["state"]=="stopped" and not retry["active"] and not retry["release_pending"], retry
    assert (home("alice")/"worker-stops").read_text().splitlines()==["stop","stop"]
    assert (home("alice")/"web-stops").read_text().splitlines()==["done"]
    print("PASS a failed custom stop holds its lease until a run-checked retry of unfinished stops",flush=True)
    origin, headers = dashboard("alice")
    check_readiness_timeout(manifest, origin, headers)

    def check_exit(active, code, state, web_pid=None):
        reason = f"worker exited with code {code}" if code else None
        if code is None:
            reason = "worker exited without a recorded status"
        path = f'/api/workspaces/{active["workspace"]}'
        _, data = request(origin, "/api/state", headers=headers)
        dashboard_row = next(row for row in json.loads(data)["workspaces"] if row["workspace"] == active["workspace"])
        for row in (cli("alice", "status"), dashboard_row):
            assert row["state"] == state and row["reason"] == reason and row["run"] == active["run"], row
            assert not row["waiting"] and not row["ready"]
            if reason:
                assert f'parcela -w {active["workspace"]} logs worker' in row["next"]
                assert ("parcela ui" in row["next"]) == (web_pid is not None)
            worker = next(s for s in row["services"] if s["name"] == "worker")
            assert worker["status"] == ("completed" if code == 0 else "exited")
            if code is None:
                assert worker["exit_issue"] == "status_unavailable" and "exit_code" not in worker
            else:
                assert worker["exit_code"] == code
            if web_pid is not None:
                assert row["active"] and row["endpoints"][0]["route"] == "published"
        if web_pid is not None:
            for command in (("up",), ("status", "--wait")):
                before = time.monotonic()
                error = cli("alice", "-w", active["workspace"], *command, success=False)["error"]
                assert time.monotonic() - before < 6 and reason in error, error
                assert f'parcela -w {active["workspace"]} logs worker' in error
                assert "parcela doctor" not in error
            _, body = request(active["endpoints"][0]["url"])
            assert json.loads(body)["pid"] == web_pid
        if reason:
            assert reason in run("alice", "parcela", "-C", home("alice"), "status")
            _, logs = request(origin, path + "/logs/worker", headers=headers)
            page = json.loads(logs)
            assert set(page) == {"lines", "page", "pages", "older", "newer",
                                 "continues_before", "continues_after"}
            assert page["page"] == page["pages"] and page["newer"] is None
            for lines in (cli("alice", "logs", "worker")["worker"], page["lines"]):
                assert reason in lines[-1], lines
            _, choices = request(origin, path + "/logs", headers=headers)
            assert "worker" in json.loads(choices)["names"]

    # Release each worker only after the owner has advertised readiness.
    for code in (7, 0):
        manifest.write_text(f"""version: 1
project: sample
services:
  worker:
    command: while ! test -f finish-{code}; do sleep 0.1; done; exit {code}
""")
        active = cli("alice", "up")
        assert active["ready"]
        run("alice", "touch", home("alice") / f"finish-{code}")
        poll(lambda: not cli("alice", "status")["active"])
        check_exit(active, code, "failed" if code else "stopped")

    # Only the worker's original parent can observe its exit code. A later
    # owner must preserve either outcome without ever restarting the worker.
    for code in (23, None):
        marker = f"fail-worker-{code}"
        manifest.write_text(MANIFEST.replace("exec /usr/bin/sleep 900",
            f"while ! test -f {marker}; do sleep 0.1; done; exit 23"))
        active = cli("alice", "up")
        apid = check_app("alice", active)
        reason = "worker exited with code 23"
        if code is None:
            reason = "worker exited without a recorded status"
            os.kill(active["owner_pid"], signal.SIGKILL)
            poll(lambda: cli("alice", "status")["owner_pid"] not in (None, active["owner_pid"]))
            active = cli("alice", "status", "--wait")
            assert check_app("alice", active) == apid
        run("alice", "touch", home("alice") / marker)
        poll(lambda: cli("alice", "status")["reason"] == reason)
        check_exit(active, code, "unavailable", apid)
        os.kill(active["owner_pid"], signal.SIGKILL)
        poll(lambda: cli("alice", "status")["owner_pid"] not in (None, active["owner_pid"]))
        poll(lambda: cli("alice", "status")["reason"] == reason)
        poll(lambda: cli("alice", "status")["endpoints"][0]["route"] == "published")
        check_exit(active, code, "unavailable", apid)
        stopped = cli("alice", "down", "--if-run", active["run"])
        assert stopped["state"] == "stopped" and not stopped["reason"], stopped
    print("PASS a replacement owner revalidates a healthy sibling after a different service fails",flush=True)

    old=cli("alice","status")["agent_pid"]
    origin,headers=dashboard("alice")
    inode=Path("/usr/local/bin/parcela").stat().st_ino
    upgrade=subprocess.run([stage,"install"],capture_output=True,timeout=20,text=True)
    assert upgrade.returncode==0,upgrade.stderr[-600:]
    assert Path("/usr/local/bin/parcela").stat().st_ino!=inode
    poll(lambda: not Path("/proc",str(old)).exists())
    assert not Path("/var/lib/parcela/prepare-fence.json").exists()
    manifest.write_text(MANIFEST)
    a=cli("alice","up")
    assert old!=a["agent_pid"]
    request(origin,"/api/state",headers=headers,status=401)
    assert cli("alice","down")["state"]=="stopped"
    print("PASS a changed artifact retires the previous agent, its sessions and its executable inode",flush=True)

    interrupted_retirement(account)
    origin,headers=dashboard("alice")
    path="/api/workspaces/"+a["workspace"]
    _,plan=request(origin,path+"/plan",headers=headers)
    params={"digest":json.loads(plan)["digest"]}
    start=prepare("up",params)
    stale=prepare("up",params)
    request(origin,path+"/up",start,headers=headers)
    current=cli("alice","status","--wait")
    assert current["run"]!=a["run"] and current["endpoints"][0]["url"]==a["endpoints"][0]["url"]
    assert cli("alice","down")["state"]=="stopped"
    request(origin,path+"/up",stale,headers=headers,status=409)
    updated=prepare("up",params)
    manifest.write_text(MANIFEST+"# changed after review\n")
    request(origin,path+"/up",updated,headers=headers,status=409)
    assert not cli("alice","status")["active"]
    print("PASS later runs and manifest changes invalidate earlier browser reviews",flush=True)
    _,record=request(origin,path+"/retirement",headers=headers)
    retired=prepare("retire",{"digest":json.loads(record)["digest"]})
    kept=home("alice").with_name("moved")
    home("alice").rename(kept)
    request(origin,path+"/retire",retired,headers=headers)
    assert (kept/"parcela.yaml").exists() and (kept/"setup-count").exists()
    run("alice","parcela","--json","-w",a["workspace"],"status",success=False)
    print("PASS explicitly retiring a missing checkout keeps its source and data",flush=True)


def native_example():
    # Use the actual documented files from a fresh enrollment. All project
    # work, including copying the example and editing it, belongs to Charlie.
    source = Path("/home/charlie/hello")
    run("charlie", "cp", "-r", "/example", str(source))
    selector = ("-C", str(source))
    plan = cli("charlie", *selector, "init")
    assert not plan["written"] and plan["project"] == "hello"
    assert (source / "parcela.yaml").read_bytes() == Path("/example/parcela.yaml").read_bytes()
    active = cli("charlie", *selector, "up")
    assert active["ready"] and not active["shares"]
    (endpoint,) = active["endpoints"]
    url = endpoint["url"]
    assert request(url)[1] == Path("/example/public/index.html").read_bytes()
    request(url, "/parcela.yaml", status=404)
    run("charlie", "sh", "-c", 'printf "Edited" > "$1"', "_", str(source / "public/index.html"))
    assert request(url, ipv6=True)[1] == b"Edited"
    status = cli("charlie", *selector, "status", "--wait")
    assert status["run"] == active["run"] and status["ready"]
    stopped = cli("charlie", *selector, "down", "--if-run", active["run"])
    assert not stopped["active"] and (source / "public/index.html").read_bytes() == b"Edited"
    print("PASS documented project, offline init, private HTTPS, public directory only, live edit and stop")


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert Path(__file__) == Path("/native-accounts.py") and os.getppid() > 1
    TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    exercise()
