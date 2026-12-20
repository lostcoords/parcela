"""Only run by the isolated systemd guest in check-native-lan-vm."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import http.client
import json
import os
from pathlib import Path
import pwd
import re
import socket
import ssl
import struct
import subprocess
import time
from urllib.parse import urlsplit
from uuid import uuid4

import native_accounts as local
from native_accounts import MANIFEST, PORT, cli, home, poll, request

ADDRESS = "192.168.52.1"
VISITOR = "192.168.52.2"
OTHER = "192.168.52.3"


@contextmanager
def visitor():
    restore = os.open("/proc/self/ns/net", os.O_RDONLY)
    try:
        with open("/run/netns/visitor", "rb") as remote:
            os.setns(remote.fileno(), os.CLONE_NEWNET)
        yield
    finally:
        os.setns(restore, os.CLONE_NEWNET)
        os.close(restore)


def announced(url):
    labels = urlsplit(url).hostname.encode().split(b".")
    name = b"".join(bytes([len(label)]) + label for label in labels) + b"\0"
    query = struct.pack("!6H", 37, 0, 1, 0, 0, 0) + name + struct.pack("!HH", 1, 1)
    with visitor(), socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.settimeout(0.35)
        client.bind((VISITOR, 0))
        client.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(VISITOR))
        for _ in range(4):
            client.sendto(query, ("224.0.0.251", 5353))
            try:
                data, sender = client.recvfrom(4096)
            except TimeoutError:
                continue
            if (sender == (ADDRESS, 5353) and data[:2] == query[:2] and name in data
                    and socket.inet_aton(ADDRESS) in data):
                return True
    return False


def private(url, source=VISITOR):
    parsed = urlsplit(url)
    assert parsed.port == PORT and parsed.scheme == "https"
    with visitor():
        sock = socket.create_connection((ADDRESS, PORT), source_address=(source, 0), timeout=2)
    sock = local.TRUST.wrap_socket(sock, server_hostname=parsed.hostname)
    assert sock.getpeercert()["subjectAltName"] == (("DNS", parsed.hostname),)
    conn = http.client.HTTPConnection(parsed.netloc, timeout=2)
    conn.sock = sock
    return conn


def closed(url):
    try:
        private(url).close()
    except (ConnectionError, ssl.SSLError):
        return True
    return False


def setup():
    for login in local.USERS:
        user = pwd.getpwnam(login)
        project = home(login)
        project.mkdir(mode=0o700)
        (project / "parcela.yaml").write_text(MANIFEST)
        for path in [project, project / "parcela.yaml"]:
            os.chown(path, user.pw_uid, user.pw_gid)
    with ThreadPoolExecutor(2) as pool:
        a, b = pool.map(lambda login: cli(login, "up"), local.USERS)
    for login, state in zip(local.USERS, (a, b)):
        state["observed_pid"] = local.check_app(login, state)
    return a, b


def publish(login, service="web"):
    def selected(state):
        share, = [s for s in state["shares"] if s["service"] == service]
        return share
    share = selected(cli(login, "share", "lan", service))
    assert share["state"] in ("announcing", "published"), share
    def ready():
        current = selected(cli(login, "status"))
        assert current["state"] in ("announcing", "published"), current
        assert current["id"] == share["id"]
        return current if current["state"] == "published" else None
    return poll(ready)


class Owner:
    def __init__(self, login):
        self.login = login
        self.origin, self.headers = local.dashboard(login)
        self.key = "/api/workspaces/" + cli(login, "status")["workspace"] + "/"

    def call(self, action, params=None, status=200):
        return json.loads(request(self.origin, self.key + action, params,
                                  headers=self.headers, status=status)[1])

    def responses(self, share, expected):
        entries = self.call("visitors/" + share["id"])["visitors"]
        visitors = {v["id"]: v for v in entries}
        assert visitors.keys() == expected.keys()
        for key, status in expected.items():
            visitor = visitors[key]
            assert visitor["state"] == "active" and visitor["code"] is None
            app = visitor["last_app_response"]
            if status is None:
                assert app is None
            else:
                assert 0 < app["at_unix"] <= time.time()
                assert app == {"status": status, "at_unix": app["at_unix"]}, app
        return visitors

    def prepare(self, action, status=200, **params):
        current = cli(self.login, "status")
        return self.call("prepare", {"revision": current["revision"],
                                     "command": {"action": action, "params": params}}, status)

    def decide(self, share, visitor, decision):
        params = dict(run=share["run"], share=share["id"], visitor=visitor["id"], decision=decision)
        plan = self.prepare("visitor", **params)
        assert plan["sharing"]["visitor"]["peer"] == visitor["peer"]
        assert plan["sharing"]["visitor"]["code"] == visitor["code"]
        assert plan["sharing"]["share"]["url"] == share["url"]
        token = {"approval": plan["approval"]}
        assert self.call("visitor", token)["ok"]
        self.call("visitor", token, 409)


def visit(url, path="/", cookie=None, *, source=VISITOR, post=False, expected=403):
    conn = private(url, source)
    headers = {"Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document"}
    if cookie:
        headers["Cookie"] = cookie
    if post:
        headers.update({"Origin": url, "Sec-Fetch-User": "?1", "Sec-Fetch-Site": "same-origin",
                        "Content-Type": "application/x-www-form-urlencoded"})
    conn.request("POST" if post else "GET", path, headers=headers)
    response = conn.getresponse()
    data = response.read()
    assert response.status == expected, (response.status, path)
    conn.close()
    return data, response.headers.get_all("Set-Cookie") or []


def browser(owner, share, decision="approve", source=VISITOR):
    url = share["url"]
    page, cookies = visit(url, source=source)
    assert b"Request access" in page and b"dashboard" not in page
    offer, = cookies
    assert all(flag in offer for flag in ["Secure", "HttpOnly", "SameSite=Strict", "Path=/"])
    cookie = offer.split(";")[0]
    page, _ = visit(url, "/_parcela/request", cookie, post=True, source=source, expected=202)
    code = re.search(b"<output>([^<]+)</output>", page).group(1).decode()
    entries = owner.call("visitors/" + share["id"])
    visitor, = [v for v in entries["visitors"] if v["code"] == code]
    assert visitor["peer"] == source and visitor["state"] == "requested"
    assert visitor["last_app_response"] is None
    assert 0 < visitor["request_expires_in"] <= 300 < visitor["access_expires_in"] <= 3600
    assert cookie not in json.dumps(entries)
    assert code not in json.dumps(cli(owner.login, "status"))
    if decision == "approve" and source == VISITOR:
        changed_plan(owner, "visitor", run=share["run"], share=share["id"], visitor=visitor["id"], decision="approve")
    owner.decide(share, visitor, decision)
    page, cookies = visit(url, "/_parcela/enter", cookie, post=True, source=source,
                          expected=303 if decision == "approve" else 403)
    if decision != "approve":
        assert not any(c.startswith("__Host-parcela-access=") for c in cookies)
        return
    access, = [c.split(";")[0] for c in cookies if c.startswith("__Host-parcela-access=")]
    return visitor["id"], access


def stream(url, access, source=VISITOR):
    conn = private(url, source)
    conn.request("GET", "/events", headers={"Cookie": access})
    response = conn.getresponse()
    assert response.status == 200 and response.readline() == b"data: 0\n"
    return conn, response


def interrupted(conn, response):
    deadline = time.monotonic() + 2
    try:
        while response.readline():
            assert time.monotonic() < deadline, "stream survived withdrawal"
    except (ConnectionError, http.client.IncompleteRead):
        pass
    finally:
        conn.close()


def policy(login, allowed):
    path = Path("/etc/permission.yaml")
    path.write_text(json.dumps({"schema": 1, "accounts": [{"login": login, "allow_lan": allowed}]}))
    subprocess.run(["parcela", "install", "--policy", path], check=True, stdout=subprocess.DEVNULL, timeout=30)


def consent(a, b, share):
    url = share["url"]
    alice, bob = Owner("alice"), Owner("bob")
    bob.call("visitors/" + share["id"], status=409)
    bob.prepare("share", audience="lan", run=b["run"], service="web", status=409)
    browser(alice, share, "deny")
    one, grant = browser(alice, share)
    two, other = browser(alice, share, source=OTHER)
    visit(url, cookie=grant, source=OTHER)
    alice.responses(share, {one: None, two: None})
    data, cookies = visit(url, "/%61?x=b%20d", grant + "; ordinary=yes", expected=200)
    info = json.loads(data)
    assert info["cookies"] == "ordinary=yes" and info["uid"] == pwd.getpwnam("alice").pw_uid
    assert info["path"] == "/%61?x=b%20d" and info["host"] == urlsplit(url).netloc
    assert cookies == ["app=kept; Secure; HttpOnly; Path=/"]
    assert info["pid"] == a["observed_pid"]
    environ = Path("/proc", str(info["pid"]), "environ").read_bytes().split(b"\0")
    assert b"PARCELA_CANDIDATE_ORIGINS=" + url.encode() in environ
    path = "/_parcela/application-route"
    data, _ = visit(url, path, grant, expected=200)
    assert json.loads(data)["path"] == path
    alice.responses(share, {one: 200, two: None})
    first, second = stream(url, grant), stream(url, other, OTHER)
    denied, _ = visit(url, "/local-only", grant, expected=403)
    assert json.loads(denied)["pid"] == info["pid"]
    visit(url, "/upstream-failure", grant, expected=502)
    current = cli("alice", "status")
    endpoint, = current["endpoints"]
    assert current["ready"] and endpoint["remote_verified"] is False
    _, allowed = request(endpoint["url"], "/local-only")
    assert json.loads(allowed)["pid"] == info["pid"]
    visitor = alice.responses(share, {one: 403, two: 200})[one]
    alice.decide(share, visitor, "revoke")
    interrupted(*first)
    visit(url, cookie=grant)
    alice.responses(share, {two: 200})
    visit(url, cookie=other, source=OTHER, expected=200)
    print("PASS app 403 stays with one visitor through edge failure and local 200, with no remote verification")
    print("PASS account-bound browser approval, denial, wrong peer and cookie filtering, selective SSE revoke")
    stale = alice.prepare("unshare", run=a["run"], share=share["id"])
    assert cli("alice", "unshare", "--if-run", a["run"], "--grant", share["id"])["shares"] == []
    interrupted(*second)
    poll(lambda: closed(url))
    assert not announced(url)
    assert local.check_app("alice", cli("alice", "status")) == info["pid"]
    print("PASS full stream drain and mDNS withdrawal leave the original app and local TLS live")
    changed_plan(alice, "share", audience="lan", run=a["run"], service="web")
    assert closed(url)
    plan = alice.prepare("share", audience="lan", run=a["run"], service="web")
    assert plan["sharing"]["url"] == url
    current, = alice.call("share", {"approval": plan["approval"]})["shares"]
    assert share["id"] != current["id"]
    alice.call("unshare", {"approval": stale["approval"]}, 409)
    poll(lambda: cli("alice", "status")["shares"][0]["state"] == "published")
    visit(url, cookie=other, source=OTHER)
    alice.call("visitors/" + share["id"], status=409)
    alice.responses(current, {})
    replacement, _ = browser(alice, current, source=OTHER)
    assert replacement != two
    alice.responses(current, {replacement: None})
    fresh = alice.prepare("unshare", run=a["run"], share=current["id"])
    assert alice.call("unshare", {"approval": fresh["approval"]})["shares"] == []
    poll(lambda: closed(url))
    print("PASS dashboard share and withdrawal, stale end confirmation and old grant denied after reissue")
    share = publish("alice")
    _, token = browser(alice, share)
    opened = stream(url, token)
    policy("alice", False)
    removed = time.monotonic()
    interrupted(*opened)
    poll(lambda: closed(url))
    # Policy removal invalidates admission before the Avahi discovery worker
    # checks its lease again (250 ms). It is not an explicit unshare receipt.
    # Keep trying real queries and refuse any new handshake during withdrawal.
    last_answer = 0
    while announced(url):
        last_answer = time.monotonic() - removed
        assert last_answer < 2, "mDNS still responding after policy removal"
        assert closed(url)
        time.sleep(0.03)
    assert closed(url)
    print(f"Last mDNS reply after policy removal at {last_answer:.3f}s")
    assert "lan_not_permitted" in cli("alice", "share", "lan", "web", success=False)["error"]
    policy("alice", True)
    assert closed(url)
    policy("bob", True)
    assert "restart_required" in cli("bob", "share", "lan", "web", success=False)["error"]
    assert local.check_app("bob", cli("bob", "status"))
    print("PASS policy removal ends streams, re-enabling never restores access or changes running origins")


def changed_plan(owner, action, **params):
    plan = owner.prepare(action, **params)
    path = home(owner.login) / "parcela.yaml"
    before = path.read_text()
    try:
        path.write_text(before + "\n# Configuration changed after confirmation\n")
        error = owner.call(action, {"approval": plan["approval"]}, 409)["error"]
        assert "plan_changed" in error, error
    finally:
        path.write_text(before)


def certificates(url):
    import hashlib
    der = ssl.PEM_cert_to_DER_cert(Path("/etc/parcela/root.crt").read_text())
    sha = hashlib.sha256(der).hexdigest()
    for path, kind in [("/_parcela/certificate", "text/html"), ("/_parcela/ca.crt", "application/x-x509-ca-cert")]:
        for method in ("GET", "HEAD", "POST"):
            conn = private(url)
            conn.request(method, path, headers={"Cookie": "irrelevant=1"})
            response = conn.getresponse()
            data = response.read()
            assert not response.getheader("Set-Cookie") and "no-store" in response.getheader("Cache-Control")
            if method == "POST":
                assert response.status == 400
            else:
                assert response.status == 200 and kind in response.getheader("Content-Type")
                if method == "HEAD":
                    assert data == b""
                elif path.endswith(".crt"):
                    assert data == der
                else:
                    assert sha.encode() in data and b"trusted channel" in data
                    assert b"alice" not in data and b"dashboard" not in data
            conn.close()
    print("PASS scoped public root download, exact SHA-256 and separate trust instructions before pairing")


def held_h2(url):
    # Negotiate HTTP/2 and exchange actual SETTINGS. Keep the session open
    # before approval to exercise cancellation independent of stream leases.
    parsed = urlsplit(url)
    with visitor():
        sock = socket.create_connection((ADDRESS, PORT), source_address=(VISITOR, 0), timeout=2)
    tls = H2.wrap_socket(sock, server_hostname=parsed.hostname)
    assert tls.selected_alpn_protocol() == "h2"
    tls.sendall(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" + bytes.fromhex("000000040000000000"))
    data = b""
    while len(data) < 9:
        chunk = tls.recv(9 - len(data))
        if not chunk:
            raise ConnectionResetError("closed during settings")
        data += chunk
    assert data[3] == 4
    tls.sendall(bytes.fromhex("000000040100000000"))
    return tls


def held_connections(a, b):
    global H2
    H2 = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    H2.set_alpn_protocols(["h2"])
    cli("bob", "down", "--if-run", b["run"])
    replacement = cli("bob", "up")
    other = publish("bob")
    url = publish("alice")["url"]
    sessions = [held_h2(url) for _ in range(32)]
    try:
        try:
            held_h2(url).close()
            raise AssertionError("per-owner private connection limit exceeded")
        except (ssl.SSLError, ConnectionError):
            pass
        alice = Owner("alice")
        assert request(alice.origin, "/api/state", headers=alice.headers)[0].status == 200
        assert not closed(other["url"])
        cli("alice", "unshare", "--if-run", a["run"])
        for conn in sessions:
            try:
                while conn.recv(4096):
                    pass
            except ConnectionError:
                pass
        assert announced(other["url"]) and not announced(url)
        assert not closed(other["url"]) and closed(url)
    finally:
        for conn in sessions:
            conn.close()
    print("PASS 32 unapproved H2 sessions leave owner controls and second account available, retirement closes every session")
    cli("bob", "down", "--if-run", replacement["run"])
    assert not announced(other["url"])
    assert publish("alice")["url"] == url
    print("PASS stop withdrew the final name and immediate reactivation survived TCP close")
    return url


def uncertain_withdrawal(a):
    share = publish("alice")
    _, cookie = browser(Owner("alice"), share)
    opened = stream(share["url"], cookie)
    owner = cli("alice", "doctor")["enrollment"]
    runtime = Path("/var/lib/parcela/accounts", owner, "state/workspaces", a["workspace"])
    launch, saved = runtime / "run.json", runtime / "run.saved"
    launch.rename(saved)
    try:
        args = ("-w", a["workspace"], "unshare", "--if-run", a["run"])
        before = cli("alice", "status")
        assert before["state"] == "uncertain" and "parcela " + " ".join(args) in before["next"]
        result = cli("alice", *args)
        assert result["state"] == "uncertain" and not result["shares"]
        interrupted(*opened)
        poll(lambda: closed(share["url"]))
        assert not announced(share["url"])
    finally:
        saved.rename(launch)
    restored = cli("alice", "status", "--wait")
    assert not restored["shares"] and local.check_app("alice", restored) == a["observed_pid"]
    assert closed(share["url"])
    print("PASS missing run record allows exact withdrawal, ends SSE and keeps access closed after recovery")


def sibling_withdrawal(previous_run):
    manifest = home("alice") / "parcela.yaml"
    manifest.write_text(MANIFEST + """
  api:
    command: exec /usr/bin/python -m http.server "$PORT" --bind 127.0.0.1
    http: {subdomain: api, healthcheck: /}
""")
    active = cli("alice", "up")
    run = active["run"]
    target = ("-w", active["workspace"])
    try:
        web, api = publish("alice"), publish("alice", "api")
        _, cookie = browser(Owner("alice"), web)
        started = time.monotonic()
        opened = stream(web["url"], cookie)
        exact = (*target, "unshare", "--grant", api["id"], "--if-run", run)
        text = local.run("alice", "parcela", *target, "status")
        assert "parcela " + " ".join(exact) in text
        stale = cli("alice", *exact[:-1], previous_run, success=False)
        assert "run_changed" in stale["error"]
        result = cli("alice", *exact)
        assert result["ready"] and result["shares"] == [web]
        assert closed(api["url"]) and not announced(api["url"])
        assert announced(web["url"])
        replacement = publish("alice", "api")
        assert replacement["id"] != api["id"]
        assert "share_unavailable" in cli("alice", *exact, success=False)["error"]
        current = cli("alice", "status")
        assert {s["service"]: s for s in current["shares"]} == {"web": web, "api": replacement}
        visit(web["url"], cookie=cookie, expected=200)
        # The fixture emits at most ten events per second. Read past any
        # bytes it could have buffered before the withdrawal and retry.
        newest = int((time.monotonic() - started) * 10) + 1
        for line in opened[1]:
            if line.startswith(b"data: ") and int(line[6:]) >= newest:
                break
        else:
            raise AssertionError("sibling stream closed")
        ended = cli("alice", *target, "unshare", "--if-run", run)
        assert ended["ready"] and not ended["shares"]
        interrupted(*opened)
        for share in (web, replacement):
            assert closed(share["url"]) and not announced(share["url"])
        for endpoint in ended["endpoints"]:
            request(endpoint["url"])
        print("PASS exact withdrawal preserves sibling SSE and reissued access, run-wide withdrawal ends both")
    finally:
        cli("alice", *target, "down", "--if-run", run)
        manifest.write_text(MANIFEST)


def delayed_withdrawal(a, url):
    daemon = int(subprocess.check_output(["systemctl", "show", "-P", "MainPID", "avahi-daemon"]))
    assert daemon > 1
    import signal
    os.kill(daemon, signal.SIGSTOP)
    try:
        for _ in range(2):
            error = cli("alice", "unshare", "--if-run", a["run"], success=False)["error"]
            assert "mdns_withdrawal_pending" in error, error
        assert closed(url)
        assert "mdns_withdrawal_pending" in cli("alice", "share", "lan", "web", success=False)["error"]
    finally:
        os.kill(daemon, signal.SIGCONT)
    def done():
        try:
            return not cli("alice", "unshare", "--if-run", a["run"])["shares"]
        except AssertionError as e:
            if "mdns_withdrawal_pending" not in str(e):
                raise
            return False
    poll(done)
    assert not announced(url)
    assert local.check_app("alice", cli("alice", "status")) == a["observed_pid"]
    print("PASS stalled Avahi reset keeps repeated unshare and reissue pending through daemon recovery")


def browsers():
    # Private pipes carry only the public app URL and comparison code.
    # No controller has a network listener, session token, or shell API.
    for brand, binary in (("Chromium", "/usr/lib/chromium/chromium"), ("Brave", "/opt/brave-bin/brave")):
        def child(login, role, reader, writer):
            net = ["ip", "netns", "exec", "visitor"] if role == "visitor" else []
            return subprocess.Popen([*net, "setpriv", "--reuid=" + login, "--regid=" + login, "--init-groups",
                                     "env", "-i", "HOME=/home/" + login, "USER=" + login, "PATH=/usr/local/bin:/usr/bin",
                                     "PARCELA_NO_TRUST=1", "PARCELA_NO_UPDATE=1", "DO_NOT_TRACK=1",
                                     "PARCELA_CHROMIUM_EXECUTABLE=" + binary, "node",
                                     "/suite/check-lan-installed.mjs", role], stdin=reader, stdout=writer,
                                    cwd=home(login))
        invite, send = os.pipe()
        decisions, reply = os.pipe()
        procs = []
        try:
            procs.append(child("alice", "owner", decisions, send))
            procs.append(child("bob", "visitor", invite, reply))
            for fd in [invite, send, decisions, reply]:
                os.close(fd)
            results = [proc.wait(timeout=60) for proc in procs]
            assert results == [0, 0], results
        finally:
            for proc in procs:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
        print("PASS", brand, "installed LAN share, comparison, revocation and withdrawal in separate guest accounts")


def exercise():
    local.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    local.TRUST.set_alpn_protocols(["http/1.1"])
    a, b = setup()
    if Path("/suite/check-lan-installed.mjs").is_file():
        browsers()
        for login, state in zip(local.USERS, (a, b)):
            cli(login, "down", "--if-run", state["run"])
        return
    endpoint = a["endpoints"][0]
    url = endpoint["url"].replace(".localhost:", ".local:")
    assert endpoint["lan_candidate"] and not b["endpoints"][0]["lan_candidate"]
    missing = cli("alice", "share", "lan", success=False)["error"]
    assert "share lan SERVICE (web)" in missing
    assert closed(url) and not announced(url)
    assert "lan_not_permitted" in cli("bob", "share", "lan", "web", success=False)["error"]
    # The combined release carries the SDK, but this fixture never provisions
    # a device or grants private app access. Distinguish the two refusals.
    refusal = "tailnet_not_permitted" if Path("/combined-archive").is_file() else "tailnet_unavailable"
    assert refusal in cli("alice", "share", "tailnet", "web", success=False)["error"]
    print("PASS explicit policy, both accounts start local, no LAN listener or advertisement")
    share = publish("alice")
    assert share["url"] == url and share["service"] == "web" and share["run"] == a["run"]
    assert announced(url) and not closed(url) and closed(endpoint["url"])
    print("PASS private interface mDNS and exact trusted TLS without loopback names")
    repeated = cli("alice", "up")
    assert repeated["shares"] == [share] and "warning" not in repeated
    manifest = home("alice") / "parcela.yaml"
    original = manifest.read_bytes()
    try:
        for edit in (b"version: [", original.replace(b"project:", b"project: other\n#")):
            assert edit != original
            manifest.write_bytes(edit)
            running = cli("alice", "up")
            assert "saved plan" in running["warning"]
            assert running["shares"] == [share] and running["ready"]
            for key in ("workspace", "run", "owner_pid", "endpoints", "services"):
                assert running[key] == repeated[key], key
    finally:
        manifest.write_bytes(original)
    assert cli("alice", "share", "lan", "web")["shares"] == [share]
    assert "run_changed" in cli("alice", "unshare", "--if-run", str(uuid4()), success=False)["error"]
    print("PASS repeated up during manifest edits retains PIDs, URLs and grant deadline, stale run cannot withdraw")
    certificates(url)
    consent(a, b, share)
    delayed_withdrawal(a, held_connections(a, b))
    uncertain_withdrawal(a)
    cli("alice", "down", "--if-run", a["run"])
    sibling_withdrawal(a["run"])


if __name__ == "__main__":
    assert os.getuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    exercise()
