"""One explicitly confirmed final run per stopped, verified checkout."""
import importlib
import json
import os
from pathlib import Path
import signal
import ssl
import subprocess

if not (__debug__ and __name__ == "__main__" and os.geteuid() == 0
        and Path(__file__) == Path("/native-teardown.py")
        and "parcelavm" in Path("/proc/cmdline").read_text().split()):
    raise SystemExit("Run only inside the disposable installation guest")

guest = importlib.import_module("native-accounts")
guest.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
hook = """  teardown:
    command: |
      set -e
      trap 'exit 0' TERM
      test "$REVIEWED" = approved
      test -z "$PORT$PARCELA_URL$PARCELA_PORT_CACHE" || exit 14
      id -u >> "$PARCELA_DATA_DIR/final"
      echo 'teardown running'
      while [ ! -e finish ]; do sleep 0.1; done
      exit {exit_code}
"""


def exercise(mode, offline=False):
    project = "final-" + mode + ("-offline" if offline else "")
    folder = guest.home("alice").with_name(project)
    guest.run("alice", "mkdir", "-m", "700", folder)
    manifest = folder / "parcela.yaml"
    guest.run("alice", "touch", manifest)
    text = guest.MANIFEST.replace("project: sample", "project: " + project)
    text = text.replace("  worker:\n", "  teardown:\n    stop: 'echo stopped >> stop-count'\n")
    text = text.replace("exec /usr/bin/sleep 900", "echo service-running; exec /usr/bin/sleep 900")
    command = hook.format(exit_code=9 if mode == "failed" else 0)
    manifest.write_text(text.replace("hooks:\n", "hooks:\n" + command))
    active = guest.cli("alice", "-C", folder, "up")
    uid = active["workspace"]
    guest.cli("alice", "-w", uid, "down", "--if-run", active["run"])
    guest.CHECKOUT = folder.name
    origin, headers = guest.dashboard("alice")
    path = "/api/workspaces/" + uid

    def call(endpoint, body=None, status=200):
        result = guest.request(origin, path + "/" + endpoint, body, headers=headers, status=status)
        return json.loads(result[1]) if status == 200 else None

    def review():
        plan = call("plan")
        final = plan["data"]["teardown"]
        assert "teardown running" in final["command"] and final["review"]
        return guest.prepare_action(origin, headers, path, plan["revision"], "teardown",
                                    {"digest": plan["digest"], "review": final["review"]})

    def current():
        return guest.cli("alice", "-w", uid, "status")

    data = Path(call("plan")["data"]["directory"])
    inputs = Path(active["environment_file"])
    setup = (folder / "setup-count").read_text()
    assert setup.rstrip().isdecimal()
    original = manifest.read_text()
    proof = data / "final"
    assert not proof.exists()
    if mode == "complete":
        stale = review()
        manifest.write_text(original + "\n# reviewed plan changed\n")
        call("teardown", stale, 409)
        manifest.write_text(original)
    stale = review()
    guest.run("alice", "python", "-c",
              "from pathlib import Path;import sys; p=Path(sys.argv[1]);"
              "p.touch(mode=0o600); p.write_text('{\"REVIEWED\":\"approved\"}')", inputs)
    call("teardown", stale, 409)
    assert not proof.exists() and not current()["active"]
    permit = review()
    final = call("teardown", permit)
    guest.poll(lambda: proof.exists() and proof.read_text() == setup)
    running = current()
    assert running["run"] == final["run"] != active["run"]
    assert running["teardown"] == "running" and running["active"]
    assert not running["endpoints"] and not running["ports"] and not running["ready"]
    assert guest.cli("alice", "doctor")["usage"]["runs"] == 1
    call("teardown", permit, 409)
    assert "teardown_active" in guest.cli("alice", "-w", uid, "up", success=False)["error"]
    if mode in ("complete", "failed"):
        if offline:
            # Let the owner finish while the edge cannot release the lease.
            # A second down must preserve the recorded exit and any failure.
            subprocess.run(["systemctl", "stop", "parcela-edge", "parcela-https.socket"], check=True)
        guest.run("alice", "touch", folder / "finish")
        if offline:
            guest.poll(lambda: current()["release_pending"])
            expected = "completed" if mode == "complete" else "failed"
            assert current()["teardown"] == expected
            stopped = guest.cli("alice", "-w", uid, "down", "--if-run", running["run"])
            assert stopped["release_pending"] and stopped["teardown"] == expected, stopped
            subprocess.run(["systemctl", "start", "parcela-https.socket", "parcela-edge"], check=True)
    elif mode == "interrupted":
        os.kill(running["owner_pid"], signal.SIGKILL)
    else:
        cancel = call("prepare", {"revision": running["revision"], "command": {
            "action": "down", "params": {"run": running["run"]}}})
        assert cancel["commands"] == []
        call("down", {"approval": cancel["approval"]})
    guest.poll(lambda: not current()["active"], seconds=20)
    result = current()
    assert result["reason"] == "retirement_pending", (mode, result)
    assert guest.cli("alice", "doctor")["usage"]["runs"] == 0
    messages = guest.cli("alice", "-w", uid, "logs")
    assert "service-running" in str(messages["teardown"]) and "teardown running" not in str(messages["teardown"])
    assert "teardown running" in str(messages["hooks_teardown"])
    if mode == "complete":
        assert result["teardown"] == "completed", result
    elif mode == "failed":
        assert result["teardown"] == "failed" and "exit code 9" in result["teardown_error"], result
    else:
        assert result["teardown"] == "unconfirmed", result
        assert "teardown_" in result["teardown_error"], result
    assert "retirement_pending" in guest.cli("alice", "-w", uid, "up", success=False)["error"]
    assert proof.read_text() == (folder / "setup-count").read_text() == setup
    assert (folder / "stop-count").read_text() == "stopped\n"
    if offline:
        origin, headers = guest.dashboard("alice")
    retirement = call("retirement")
    final = guest.prepare_action(origin, headers, path, retirement["revision"], "retire",
                                 {"digest": retirement["digest"]})
    assert call("retire", final)["retired"] == uid
    assert proof.read_text() == setup and manifest.read_text() == original


for case in ("complete", "failed", "interrupted", "cancel"):
    exercise(case)
for case in ("complete", "failed"):
    exercise(case, offline=True)
print("PASS reviewed final hooks respect quotas, changed inputs and cancellation, preserve outcomes through offline stops and never replay")
