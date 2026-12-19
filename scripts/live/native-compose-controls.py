"""Drive the installed account dashboards inside check-compose-vm."""
from contextlib import closing
import json
import shutil
from pathlib import Path


def exercise(guest, origin, headers, status):
    accounts = guest.guest
    left = Path(status["path"])
    original = guest.verify(left, status)

    def endpoint(item, action):
        return f"/api/workspaces/{item['workspace']}/{action}"

    def review(item, action, **params):
        return {"revision": item["revision"],
                "command": {"action": action, "params": {"run": item["run"], **params}}}

    def prepare_stop(item):
        _, body = accounts.request(origin, endpoint(item, "prepare"), review(item, "down"), headers=headers)
        decision = json.loads(body)
        command, = decision["commands"]
        assert command["name"] == "dependencies"
        assert "Stop recorded containers by ID" in command["command"] and "Retain volumes" in command["command"]
        return {"approval": decision["approval"]}

    def confirm_stop(item, approval):
        # Docker's five-second stop grace can outlast the short GET
        # timeout. Wait for this exact confirmation without replaying it.
        with closing(accounts.connect(origin)) as conn:
            conn.sock.settimeout(32)
            conn.request("POST", endpoint(item, "down"), json.dumps(approval), headers)
            response = conn.getresponse()
            assert response.status == 200, response.status
            stopped = json.loads(response.read())
        assert stopped["workspace"] == item["workspace"] and stopped["state"] == "stopped"
        assert not stopped["active"] and not stopped["release_pending"]
        project = guest.inventory(item["workspace"])
        assert project["program"]["active"] is None and project["observed"]["containers"] == ids
        containers = json.loads(guest.docker("container", "inspect", *ids.values()))
        assert {c["Id"] for c in containers} == set(ids.values())
        assert all(not c["State"]["Running"] for c in containers)
        assert guest.docker("volume", "inspect", "--format", "{{.Name}}", volume) == volume

    for name in ("web", "dependencies"):
        _, body = accounts.request(origin, endpoint(status, "prepare"), review(status, "restart", service=name),
                                   headers=headers, status=409)
        assert "compose_cli_required" in json.loads(body)["error"]

    source = guest.prepare("dashboard")
    active = guest.cli(source, "up")
    ids = guest.verify(source, active)
    assert set(ids.values()).isdisjoint(original.values())
    volume = guest.inventory(active["workspace"])["project"] + "_items"
    guest.docker("exec", ids["writer"], "/usr/bin/bash", "-c", "printf retained > /data/dashboard")
    stale = prepare_stop(active)
    approved = prepare_stop(active)
    assert stale != approved

    # A valid session on the other account cannot prepare or redeem Alice's
    # stop. Alice cannot apply it to a different checkout on the same engine.
    bob = accounts.home("bob")
    accounts.run("bob", "mkdir", "-m", "700", bob)
    (bob / "parcela.yaml").write_text(accounts.MANIFEST)
    shutil.chown(bob / "parcela.yaml", "bob", "bob")
    accounts.cli("bob", "init", "--inputs")
    other, auth = accounts.dashboard("bob")
    assert other != origin
    _, body = accounts.request(other, endpoint(active, "prepare"), review(active, "down"), headers=auth, status=409)
    assert "unknown_workspace" in json.loads(body)["error"]
    accounts.request(other, endpoint(active, "down"), approved, headers=auth, status=409)
    accounts.request(origin, endpoint(status, "down"), approved, headers=headers, status=409)
    assert guest.verify(source, guest.cli(source, "status")) == ids

    confirm_stop(active, approved)
    accounts.request(origin, endpoint(active, "down"), approved, headers=headers, status=409)

    # Try an unused approval against the next run, with the same container
    # IDs. Rejecting only replays of a consumed approval cannot pass this.
    again = guest.cli(source, "up")
    assert again["workspace"] == active["workspace"] and again["run"] != active["run"]
    _, body = accounts.request(origin, endpoint(again, "down"), stale, headers=headers, status=409)
    assert "run_changed" in json.loads(body)["error"]
    assert guest.verify(source, guest.cli(source, "status")) == ids
    assert guest.docker("exec", ids["reader"], "/usr/bin/cat", "/data/dashboard") == "retained"
    confirm_stop(again, prepare_stop(again))

    current = guest.cli(left, "status")
    assert current["run"] == status["run"] and current["owner_pid"] == status["owner_pid"]
    assert guest.verify(left, current) == original
    print("PASS dashboard refuses Compose restart and cross-account, wrong-workspace or stale stops, preserves volume on confirmed stop", flush=True)
