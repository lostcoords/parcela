"""Deliberate publication failures in the isolated device guest only."""
import json
from pathlib import Path
import shutil
import time

import accounts
from accounts import cli, poll
from device import diagnosis, marker, wait_ready
from private_apps import app, closed, request, services, share, status, stop_grant


def pending(action, error="tailnet_withdrawal_pending"):
    problem = cli("alice", *action, success=False)["error"]
    assert error in problem, problem


def same_login():
    path = Path("/home/alice/second")
    path.mkdir(mode=0o700)
    manifest = path / "parcela.yaml"
    manifest.write_text(accounts.MANIFEST.replace("project: sample", "project: second"))
    for entry in path, manifest:
        shutil.chown(entry, "alice", "alice")
    result = json.loads(accounts.run("alice", "parcela", "--json", "-C", str(path), "up"))
    address = result["endpoints"][0]["url"]
    stream = accounts.connect(address)
    stream.request("GET", "/events")
    events = stream.getresponse()
    assert events.readline() == b"data: 0\n"
    events.readline()
    return result, stream, events


def fresh(state):
    current = cli("alice", "-w", state["workspace"], "status")
    assert current["ready"] and current["run"] == state["run"]
    assert current["owner_pid"] == state["owner_pid"] and current["agent_pid"] == state["agent_pid"]
    assert current["last_renewal_ms"] >= state["last_renewal_ms"]
    return current


def restart():
    origin, headers = accounts.dashboard("alice")
    current = status("alice")
    path = "/api/workspaces/" + current["workspace"] + "/"
    command = {"action": "restart", "params": {"service": "web", "run": current["run"]}}
    plan = {"command": command, "revision": current["revision"]}
    _, answer = accounts.request(origin, path + "prepare", plan, headers=headers)
    authorization = {"approval": json.loads(answer)["approval"]}
    accounts.request(origin, path + "restart", authorization, headers=headers)
    return origin, headers


def finish(*selector):
    try:
        return not cli("alice", "unshare", *selector)["shares"]
    except AssertionError as problem:
        if "tailnet_withdrawal_pending" not in str(problem):
            raise
        return False


def main():
    host, _, assignments = services()
    name, pid, run = assignments["alice"]
    sibling, stream, events = same_login()
    old, = status("alice")["shares"]
    delayed = marker("slow-withdraw-1")
    exact = ("--grant", old["id"], "--if-run", run)
    pending(["unshare", *exact])
    assert closed(1)
    def notice():
        grant, = status("alice")["shares"]
        return grant if grant["state"] == "tailnet_withdrawal_pending" else None
    grant = poll(notice)
    assert grant["id"] == old["id"]
    assert diagnosis("alice")["private_withdrawals"] == {name:"tailnet_withdrawal_pending"}
    assert not diagnosis("bob").get("private_withdrawals")
    pending(["share", "tailnet", "web"])
    assert status("alice")["shares"][0]["id"] == old["id"]
    assert request(2, assignments["bob"][0]) == 403
    assert fresh(sibling)["ready"]
    poll(lambda: finish(*exact))
    delayed.unlink()
    print("PASS delayed withdrawal blocks republish, preserves the scoped notice and leaves both owners active")

    denied = marker("unapproved-1")
    share("alice", "service_approval_required")
    assert closed(1)
    denied.unlink()
    stop_grant("alice", run, 1, name, pid)
    activation = marker("slow-publish-1")
    grant, = cli("alice", "share", "tailnet", "web")["shares"]
    assert grant["state"] == "verifying"
    time.sleep(0.2)
    pending(["unshare"])
    assert closed(1)
    poll(finish)
    assert closed(1)
    activation.unlink()
    print("PASS absent network approval and late publication after cancellation leave no private listener")

    share("alice")
    delayed = marker("slow-withdraw-1")
    origin, headers = restart()
    renewed = fresh(sibling)
    assert renewed["last_renewal_ms"] > sibling["last_renewal_ms"]
    assert accounts.request(origin, "/api/state", headers=headers)[0].status == 200
    replaced = status("alice")
    assert replaced["run"] == run and not replaced["shares"]
    assert accounts.check_app("alice", replaced) != pid
    assert closed(1)
    poll(lambda: not diagnosis("alice").get("private_withdrawals"))
    delayed.unlink()
    assert fresh(renewed)["ready"]
    assert request(2, assignments["bob"][0]) == 403
    # Read through the buffered events up to a message generated after the restart.
    deadline = time.monotonic() + 3
    for i in range(1, 66):
        assert events.readline() == ("data: " + str(i) + "\n").encode()
        assert events.readline() == b"\n"
        assert time.monotonic() < deadline
    stream.close()
    print("PASS delayed SDK cleanup during HTTP replacement preserves dashboard, sibling SSE and other Service")

    share("alice")
    failed = marker("fail-withdraw-1")
    pending(["down", "--if-run", run], "tailnet_withdrawal_failed")
    poll(lambda: not cli("alice", "status")["active"])
    assert diagnosis("alice")["private_withdrawals"] == {name:"tailnet_withdrawal_failed"}
    same, pid, next_run = app("alice")
    assert same == name and next_run != run and closed(1)
    pending(["share", "tailnet", "web"], "tailnet_withdrawal_failed")
    # A failed advertisement closes the whole embedded device. Bob may
    # have his own unconfirmed withdrawal, never a record of Alice's.
    bob = diagnosis("bob").get("private_withdrawals", {})
    assert set(bob) <= {assignments["bob"][0]}, bob
    assert status("bob")["run"] == assignments["bob"][2]
    assert fresh(sibling)["ready"]
    failed.unlink()
    wait_ready("alice", host)
    assert not diagnosis("alice").get("private_withdrawals")
    assert not diagnosis("bob").get("private_withdrawals")
    assert closed(1) and closed(2)
    assert not status("alice")["shares"]
    share("alice")
    stop_grant("alice", next_run, 1, name, pid)
    print("PASS failed withdrawal stays visible, permits local reuse and requires verified device recovery")
    cli("alice", "down")
    cli("alice", "-w", sibling["workspace"], "down")
    cli("bob", "down")


if __name__ == "__main__":
    main()
