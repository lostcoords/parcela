"""One explicitly confirmed final run per stopped, verified checkout."""
import importlib
import json
import os
from pathlib import Path
import signal
import ssl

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
      exit 0
"""


def exercise(mode):
    folder = guest.home("alice").with_name("final-" + mode)
    guest.run("alice", "mkdir", "-m", "700", folder)
    manifest = folder / "parcela.yaml"
    guest.run("alice", "touch", manifest)
    text = guest.MANIFEST.replace("project: sample", "project: final-" + mode)
    text = text.replace("  worker:\n", "  teardown:\n    stop: 'echo stopped >> stop-count'\n")
    text = text.replace("exec /usr/bin/sleep 900", "echo service-running; exec /usr/bin/sleep 900")
    command = hook.replace("exit 0\n", "exit 9\n") if mode == "failed" else hook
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
        guest.run("alice", "touch", folder / "finish")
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
    retirement = call("retirement")
    final = guest.prepare_action(origin, headers, path, retirement["revision"], "retire",
                                 {"digest": retirement["digest"]})
    assert call("retire", final)["retired"] == uid
    assert proof.read_text() == setup and manifest.read_text() == original


for case in ("complete", "failed", "interrupted", "cancel"):
    exercise(case)
print("PASS reviewed final hooks respect quotas, changed inputs, owner loss and cancellation without replay")
