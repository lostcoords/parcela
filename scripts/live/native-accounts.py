"""End-to-end checks that only run under native-guest.sh in a fresh KVM guest."""
from concurrent.futures import ThreadPoolExecutor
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
from uuid import uuid4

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
    selector = [] if "-w" in command else ["-C", str(home(login))]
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
    assert url.scheme == "https" and url.port == PORT and url.hostname.endswith(".localhost")
    s = socket.create_connection(("::1" if ipv6 else "127.0.0.1", PORT), timeout=4)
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
        assert response.status == status, (path, response.status, status, data[:180])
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


def dashboard(login):
    launch = cli(login, "ui")["launch"]
    origin, ticket = launch.split("/#login=")
    assert len(ticket) == 64
    response, content = request(origin)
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
    _, data = request(origin, "/api/state", headers=headers)
    state = json.loads(data)
    assert state["account"]["login"] == login
    assert len(state["workspaces"]) == 1 and state["workspaces"][0]["path"] == str(home(login))
    request(origin, "/api/logout", {}, headers=headers, status=403)
    headers["X-CSRF-Token"] = state["csrf"]
    return origin, headers


def exercise():
    for login in USERS:
        user = pwd.getpwnam(login)
        project = home(login)
        project.mkdir(mode=0o700)
        (project / "parcela.yaml").write_text(MANIFEST)
        for path in [project, project / "parcela.yaml"]:
            os.chown(path, user.pw_uid, user.pw_gid)
        assert cli(login, "doctor")["agent"] == "not_running"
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
    request(other, "/api/logout", {}, headers=bob)
    request(other, "/api/state", headers=bob, status=401)
    path = "/api/workspaces/" + a["workspace"]
    _, data = request(origin, path + "/plan", headers=headers)
    plan = json.loads(data)
    assert plan["workspace"] == a["workspace"] and len(plan["digest"]) == 64
    request(origin, path + "/down", {"run": str(uuid4())}, headers=headers, status=409)
    request(origin, path + "/down", {"run": a["run"], "another": "value"}, headers=headers, status=409)
    request(origin, path + "/down", {"run": a["run"]}, headers={**headers, "Sec-Fetch-Site":"same-site"}, status=403)
    print("PASS single-use login, CSRF, cookie expiry on logout, account separation and stale action rejection", flush=True)
    for key in ["agent_pid", "owner_pid"]:
        os.kill(a[key], signal.SIGKILL)
        updated = cli("alice", "status", "--wait")
        assert updated[key] != a[key] and updated["run"] == a["run"]
        assert check_app("alice", updated) == apid
        assert check_app("bob", b) == bpid
        a = updated
    request(origin, "/api/state", headers=headers, status=401)
    print("PASS agent and owner replacement retained verified running services and dropped the old dashboard session", flush=True)
    for login, value in zip(USERS, [a, b]):
        assert cli(login, "down", "--if-run", value["run"])["state"] == "stopped"
        assert not poll(lambda: cli(login, "status") if not cli(login, "status")["active"] else None)["active"]
        request(value["endpoints"][0]["url"], status=503)
    assert not Path("/proc", str(apid)).exists() and not Path("/proc", str(bpid)).exists()
    print("PASS explicit stop withdraws both routes and releases process and port ownership", flush=True)


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert Path(__file__) == Path("/native-accounts.py") and os.getppid() > 1
    TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    exercise()
