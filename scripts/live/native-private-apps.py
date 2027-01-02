"""No-NIC KVM proof of the installed app path, with an isolated SDK and test CA."""
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import socket
import ssl
import time
from urllib.parse import urlsplit

import accounts
from accounts import cli, poll
from device import APPROVED, PEERS, ROOT, ZONE, Browser, approve, certificate, prepare, provision, wait_ready


def apply(policy):
    provision(policy)
    for login in PEERS:
        wait_ready(login, policy["device"]["fqdn"])


def status(login):
    result = cli(login, "status", "--wait")
    assert result["ready"]
    return result


def app(login):
    state = cli(login, "up")
    pid = accounts.check_app(login, state)
    origin = state["endpoints"][0]["tailnet_candidate"]
    host = urlsplit(origin).hostname
    assert origin == "https://" + host and not state["shares"]
    return host, pid, state["run"]


def port(slot, peer=1):
    return (36500 + slot * 10 if slot else 36440) + peer


def closed(slot):
    with socket.socket() as client:
        client.settimeout(1)
        return client.connect_ex(("127.0.0.1", port(slot))) != 0


def request(slot, name, authority=None, peer=1):
    context = ssl.create_default_context(cafile=ROOT)
    context.set_alpn_protocols(["http/1.1"])
    with socket.create_connection(("127.0.0.1", port(slot, peer)), timeout=3) as raw:
        with context.wrap_socket(raw, server_hostname=name) as tls:
            conn = http.client.HTTPConnection(name, timeout=3)
            conn.sock = tls
            try:
                conn.request("GET", "/", headers={"Host": authority or name})
                response = conn.getresponse()
                response.read()
                return response.status
            finally:
                conn.close()


def visit(slot, name, path="/", cookie=None, *, post=False, peer=3):
    context = ssl.create_default_context(cafile=ROOT)
    context.set_alpn_protocols(["http/1.1"])
    headers = {"Host": name, "Sec-Fetch-Mode": "navigate", "Sec-Fetch-Dest": "document"}
    if cookie:
        headers["Cookie"] = cookie
    if post:
        headers.update({"Origin": "https://" + name, "Sec-Fetch-User": "?1", "Sec-Fetch-Site": "same-origin",
                        "Content-Type": "application/x-www-form-urlencoded"})
    with socket.create_connection(("127.0.0.1", port(slot, peer)), timeout=3) as raw:
        with context.wrap_socket(raw, server_hostname=name) as tls:
            conn = http.client.HTTPConnection(name, timeout=3)
            conn.sock = tls
            conn.request("POST" if post else "GET", path, headers=headers)
            response = conn.getresponse()
            return response.status, response.read(), response.headers.get_all("Set-Cookie") or []


def approved_guest(owner, slot, name):
    """Another person's device. It asks, and the owner compares its code."""
    status, _, cookies = visit(slot, name)
    offer = cookies[0].split(";")[0]
    assert status == 403
    status, page, _ = visit(slot, name, "/_parcela/request", offer, post=True)
    assert status == 202
    owner.step("app-approve", re.search(b"<output>([^<]+)</output>", page).group(1).decode())
    status, _, cookies = visit(slot, name, "/_parcela/enter", offer, post=True)
    access, = [c for c in cookies if c.startswith("__Host-parcela-access=")]
    assert status == 303 and "SameSite=Lax" in access
    access = access.split(";")[0]
    assert visit(slot, name, cookie=access)[0] == 200
    return access


def unavailable(slot, host):
    try:
        request(slot, host)
    except (ssl.SSLError, ConnectionError, http.client.RemoteDisconnected):
        return True
    return False


def expect(login, expected="published"):
    def ready():
        state = cli(login, "status")
        assert state["ready"]
        grant, = state["shares"]
        assert grant["audience"] == "tailnet" and grant["state"] in ("verifying", expected), grant
        return grant if grant["state"] == expected else None
    return poll(ready)


def share(login, expected="published"):
    grant, = cli(login, "share", "tailnet", "web")["shares"]
    current = expect(login, expected)
    assert grant["id"] == current["id"]
    return current


def same_local(login, pid):
    assert accounts.check_app(login, status(login)) == pid


def stop_grant(login, run, slot, host, pid):
    state = cli(login, "unshare", "--if-run", run)
    assert not state["shares"]
    poll(lambda: closed(slot) if slot else unavailable(slot, host))
    same_local(login, pid)


def renewal(owner, login, zone, grant):
    def observed(state):
        current, = cli(login, "status")["shares"]
        assert current["id"] == grant["id"] and current["state"] == "published"
        assert current["expires_at"] == grant["expires_at"]
        certificate = current["certificate"]
        return certificate if certificate["state"] == state else None

    original = grant["certificate"]
    assert original["state"] == "ready" and original["expires_at"] > time.time()
    install_leaf(zone, "*.elsewhere.example")
    pending = poll(lambda: observed("renewal_pending"), 45)
    assert pending["expires_at"] == original["expires_at"]
    owner.step("app-renewal-pending")
    owner.step("app-live")
    install_leaf(zone, "*.private.example")
    assert poll(lambda: observed("ready"), 45)["expires_at"] > original["expires_at"]
    owner.step("app-renewed")
    owner.step("app-live")
    print("PASS failed wildcard renewal warns only the owner and repair preserves the grant and SSE")


def browser_access(host, login, assignment, slot, *, zone=None, change_dns=None):
    name, pid, run = assignment
    peer = 1 if login == "alice" else 2
    with Browser(login, host, peer, name, slot, saved=True) as owner:
        if slot:
            approve(owner, host)
        else:
            # A names-policy replacement does not create a second approval.
            # A new edge must reject the old session before the approved
            # profile opens the bookmark and signs in automatically.
            owner.step("denied")
            owner.step("bookmark")
            install_leaf(zone, "*.elsewhere.example")
            share(login, "private_certificate_unavailable")
            assert unavailable(slot, name) and request(slot, host) == 200
            owner.step("app-certificate-issue")
            assert not status(login)["shares"]
            same_local(login, pid)
            print("PASS paired dashboard reports the wrong certificate and clears only the failed share")
            install_leaf(zone, "*.private.example")
        owner.step("app-share")
        current = expect(login)
        assert current["url"] == "https://" + name
        assert share(login) == current
        owner.step("app-offer")
        owner.step("app-open")
        guest = approved_guest(owner, slot, name)
        owner.step("app-reject")
        print("PASS paired dashboard separates app 200 and 403 from peer denial, without remote verification")
        print("PASS the owner's paired device opens its app at once, and another device needs approval")
        if zone:
            renewal(owner, login, zone, current)
        owner.step("app-revoke")
        assert visit(slot, name, cookie=guest)[0] == 403
        owner.step("app-live")
        owner.step("state")
        revoked, guest = guest, approved_guest(owner, slot, name)
        before = time.monotonic()
        stop_grant(login, run, slot, name, pid)
        owner.step("app-lost")
        assert time.monotonic() - before < 2
        owner.step("app-ended")
        owner.step("state")
        successor = share(login)
        assert current["id"] != successor["id"]
        # An approval belongs to the app and that one device, not the share.
        assert visit(slot, name, cookie=guest)[0] == 200
        assert visit(slot, name, cookie=revoked)[0] == 403
        owner.step("app-open")
        if change_dns:
            change_dns()
            poll(lambda: cli(login, "status")["shares"][0]["state"] == "private_dns_unavailable")
            owner.step("app-lost")
            owner.step("app-dns-issue")
            assert unavailable(slot, name)
            owner.step("state")
        else:
            # Revoking also forgets the browser for the next share.
            owner.step("app-revoke")
        stop_grant(login, run, slot, name, pid)
    print("PASS", "Service" if slot else "operator domain",
          "revocation, confirmed withdrawal, remembered approval and unchanged local PID")


def operator_zone(suffix):
    directory = Path("/var/lib/parcela/edge/certificates", suffix)
    for path in (directory.parent, directory):
        path.mkdir(mode=0o700, exist_ok=True)
        shutil.chown(path, "parcela-edge", "parcela-edge")
        path.chmod(0o700)
    return dict(owner="alice", suffix=suffix, certificate=str(directory / "chain.pem"),
                key=str(directory / "key.pem"))


def install_leaf(zone, host):
    certificate(host, "operator")
    for src, dest in [("operator.key", "key"), ("operator.crt", "certificate")]:
        path = Path(zone[dest])
        shutil.copyfile(ZONE / src, path)
        shutil.chown(path, "parcela-edge", "parcela-edge")
        path.chmod(0o600)


def share_on_start(login, on):
    origin, headers = accounts.dashboard(login)
    accounts.request(origin, "/api/preferences", {"share_on_start": on, "colors": {}}, headers=headers)


def standing(login, name, run):
    """Sharing on start covers each service once per run, and only for its owner."""
    def automatic():
        poll(lambda: cli(login, "status")["shares"])
        return expect(login)

    share_on_start(login, True)
    assert automatic()["url"] == "https://" + name
    assert not cli(login, "unshare", "--if-run", run)["shares"]
    time.sleep(8)
    assert not status(login)["shares"], "an ended share came back in the same run"
    cli(login, "down")
    state = cli(login, "up")
    # The share can already be there when the command returns.
    pid = accounts.check_app(login, {**state, "shares": []})
    assert automatic()["run"] == state["run"] != run
    assert not cli("alice", "status")["shares"]
    share_on_start(login, False)
    assert not cli(login, "unshare", "--if-run", state["run"])["shares"]
    print("PASS sharing on start happens once per run and leaves an ended share and another owner alone")
    return name, pid, state["run"]


def services():
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"]
    assert Path("/sys/block/vda/serial").read_text().strip() == "device-install"
    host = prepare()
    policy = json.loads(APPROVED.read_text())["tailnet"]
    accounts.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    accounts.TRUST.set_alpn_protocols(["http/1.1"])
    local = cli("alice", "up")
    assert not local["shares"] and not local["endpoints"][0].get("tailnet_candidate")
    pid = accounts.check_app("alice", local)
    assert "tailnet_not_permitted" in cli("alice", "share", "tailnet", "web", success=False)["error"]
    # Sharing starts on its own by default. These checks share by hand.
    cli("bob", "up")
    for login in PEERS:
        share_on_start(login, False)
    cli("bob", "down")
    policy.update(apps=PEERS)
    apply(policy)
    same_local("alice", pid)
    assert "restart_required" in cli("alice", "share", "tailnet", "web", success=False)["error"]
    cli("alice", "down")
    assignments = {login: app(login) for login in PEERS}
    names = [assignments[login][0] for login in PEERS]
    assert names[0] != names[1]
    policy["services"] = []
    for slot, login in enumerate(PEERS, start=1):
        name = assignments[login][0]
        assert re.fullmatch(r"app-[a-z2-7]{10}\.tail-test\.ts\.net", name)
        missing = cli(login, "share", "tailnet", success=False)["error"]
        assert "share tailnet SERVICE (web)" in missing
        problem = cli(login, "share", "tailnet", "web", success=False)["error"]
        assert all(part in problem for part in ("service_approval_required", name, "vm-device")), problem
        assert closed(slot)
        certificate(name, "service-" + str(slot))
        certificate(name, "service-" + str(slot) + "-next")
        policy["services"].append(dict(owner=login, fqdn=name, ips=["100.64.78." + str(slot)],
                                       sole_host="vm-device"))
    apply(policy)
    for slot, login in enumerate(PEERS, start=1):
        same_local(login, assignments[login][1])
        assert closed(slot)
    print("PASS private origin requires restart, exact Service assignment and explicit publication")
    assignments["bob"] = standing("bob", names[1], assignments["bob"][2])
    share("bob")
    share("alice")
    for slot, name, other in [(1, names[0], names[1]), (2, names[1], names[0])]:
        assert request(slot, name) == 403
        assert unavailable(slot, other) and unavailable(slot, host)
        assert request(slot, name, other) in (400, 421)
    print("PASS concurrent Services on one device refuse unrelated SNI and authority")
    return host, policy, assignments


def retire(login, service):
    origin, headers = accounts.dashboard(login)
    key = cli(login, "status")["workspace"]
    route = "/api/workspaces/" + key + "/"

    def call(action, data=None):
        return json.loads(accounts.request(origin, route + action, data, headers=headers)[1])

    plan = call("retirement")
    definitions = ["svc:" + service.split(".")[0]]
    assert plan["service_definitions"] == definitions
    command = {"action": "retire", "params": {"digest": plan["digest"]}}
    ticket = call("prepare", {"revision": plan["revision"], "command": command})
    result = call("retire", {"approval": ticket["approval"]})
    assert result == {"retired": key, "service_definitions": definitions}
    assert (accounts.home(login) / "parcela.yaml").is_file()


def main():
    host, policy, assignments = services()
    names = [assignments[login][0] for login in PEERS]
    stop_grant("alice", assignments["alice"][2], 1, names[0], assignments["alice"][1])
    browser_access(host, "alice", assignments["alice"], 1)
    assert request(2, names[1]) == 403
    cli("bob", "down")
    poll(lambda: closed(2))
    del policy["services"]
    zone = operator_zone("private.example")
    sibling = dict(operator_zone("sibling.example"), owner="bob")
    policy.update(names="domains", apps=["alice", "bob"], zones=[zone, sibling])
    apply(policy)
    same_local("alice", assignments["alice"][1])
    assert "restart_required" in cli("alice", "share", "tailnet", "web", success=False)["error"]
    cli("alice", "down")
    domain = app("alice")
    assert domain[0].endswith(".private.example") and unavailable(0, domain[0])
    other = app("bob")
    assert other[0].endswith(".sibling.example")
    # services() proved this is the disposable no-NIC installation guest.
    hosts = Path("/etc/hosts")
    original = hosts.read_text()
    device, = policy["device"]["ips"]
    stale = "100.64.77.2"

    def replace_hosts(content):
        # The unrelated grant must never observe a partially written file.
        pending = hosts.with_name("hosts.private-apps")
        pending.write_text(content)
        pending.chmod(0o644)
        pending.replace(hosts)

    def records(*answers):
        lines = [f"{device} {other[0]} {other[0]}."]
        lines.extend(f"{ip} {domain[0]} {domain[0]}." for ip in answers)
        replace_hosts(original + "\n" + "\n".join(lines) + "\n")

    try:
        records(device)
        install_leaf(sibling, "*.sibling.example")
        other_grant = share("bob")
        share("alice", "private_certificate_unavailable")
        assert unavailable(0, domain[0]) and request(0, host) == 200
        stop_grant("alice", domain[2], 0, domain[0], domain[1])
        print("PASS missing operator certificate closes only the private app")
        install_leaf(zone, "*.private.example")
        for answers in [(), (stale,), (device, stale)]:
            records(*answers)
            share("alice", "private_dns_unavailable")
            assert unavailable(0, domain[0]) and request(0, other[0]) == 403
            stop_grant("alice", domain[2], 0, domain[0], domain[1])
        records(device)
        browser_access(host, "alice", domain, 0, zone=zone, change_dns=lambda: records(stale))
        assert expect("bob") == other_grant and request(0, other[0]) == 403
        stop_grant("bob", other[2], 0, other[0], other[1])
        cli("bob", "down")
        print("PASS missing, stale and mixed app DNS block admission and DNS loss closes only the affected stream")
    finally:
        replace_hosts(original)
    assert all(closed(i) for i in range(1, 5))
    cli("alice", "down")
    print("PASS operator wildcard uses the device listener with zero Service listeners")
    retire("alice", names[0])
    retire("bob", names[1])
    print("PASS retirement identifies only each owner's assigned Service after switching to wildcard DNS")


if __name__ == "__main__":
    main()
