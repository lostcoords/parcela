"""Read-only health and live policy checks in the disposable Linux install guest."""
import importlib
import json
import os
from pathlib import Path
import re
import signal
import ssl
import subprocess
import termios
import time

if not (__debug__ and __name__ == "__main__" and Path(__file__) == Path("/native-health.py")
        and os.geteuid() == 0 and os.getppid() > 1
        and "parcelavm" in Path("/proc/cmdline").read_text().split()):
    raise SystemExit("Run only inside the isolated installation guest")

fixture = importlib.import_module("native-accounts")
fixture.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")


def doctor(login):
    value = fixture.cli(login, "doctor")
    serialized = json.dumps(value)
    # Even the caller's own project, bindings and sign-in material are private.
    for forbidden in ("sample", "alice", "localhost", "/home/", "proof", "binding", "login=", "csrf", "Cookie"):
        assert forbidden not in serialized
    return value


def quotas(report):
    return report["max_runs"], report["max_names"], report["streams"]


def change_limits(runs, names, streams):
    subprocess.run(["parcela", "install", "--account", "bob",
                    "--max-runs", str(runs), "--max-names", str(names), "--streams", str(streams)],
                   check=True, stdout=subprocess.DEVNULL, timeout=22)


def installed(*args, width=120, interactive=False, no_bookmark=False, **settings):
    # Keep stdin on the terminal even when redirecting stdout. Never include
    # captured output in failures: ui prints a real one-use login link.
    home = fixture.home("bob")
    env = dict(PATH=os.environ["PATH"], HOME=str(home.parent), USER="bob",
               TERM="xterm-256color", PARCELA_NO_TRUST="1", **settings)
    master, slave = os.openpty()
    with os.fdopen(master, "rb", buffering=0) as output, os.fdopen(slave, "wb") as tty:
        termios.tcsetwinsize(tty, (30, width or 120))
        result = subprocess.run(
            ["setpriv", "--reuid=bob", "--regid=bob", "--init-groups", "parcela", *args],
            cwd=home, env=env, stdin=tty, stdout=tty if width else subprocess.PIPE,
            stderr=tty if interactive else subprocess.PIPE, timeout=12, check=not no_bookmark)
        if no_bookmark:
            assert result.returncode and b"No private dashboard configured" in result.stderr
            assert b"#login=" not in result.stderr and not result.stdout
        else:
            assert not result.stderr, args
        if not width:
            return result.stdout.decode()
        os.set_blocking(master, False)
        return (output.read() or b"").decode().replace("\r\n", "\n")


def check_terminal(running, origin, fingerprint):
    def plain(text):
        assert "\x1b[" in text
        return re.sub(r"\x1b\[[0-9;]*m", "", text)

    app = running["endpoints"][0]["url"]
    for width in (120, 40):
        for flags in ([], ["--verbose"]):
            status = plain(installed("status", *flags, width=width))
            assert all(item in status for item in ("Ready", "web", app, "worker", "Running"))
            assert bool(re.search(r"Service +Status +Local URL", status)) == (width == 120)
            if flags:
                assert all(running[key] in status for key in ("path", "workspace", "run", "next"))
            else:
                assert "~/sample" in status and running["run"] not in status

    raw = installed("status", "--verbose", "--json", CLICOLOR_FORCE="1")
    assert "\x1b" not in raw and json.loads(raw)["run"] == running["run"]
    assert "Usage:" in plain(installed("--help"))
    help_text = installed("--help", NO_COLOR="1")
    assert "Usage:" in help_text and "\x1b" not in help_text
    health = plain(installed("doctor"))
    assert "User service" in health and "TLS verified" in health and fingerprint in health
    assert "sample" not in health and "#login=" not in health and "parcela status" in health

    link = re.escape(origin) + r"/#login=[0-9a-f]{64}"
    ui = plain(installed("ui", interactive=True, SSH_TTY="/dev/pts/0"))
    assert re.search("^" + link + "$", ui, re.MULTILINE)
    assert "Over SSH, .localhost" in ui and "one-use" in ui and "--pair" not in ui
    # A redirected local command may print a one-use ticket. A plain SSH
    # pipe can only return an enrolled, ready bookmark. This host has none.
    pipe = installed("ui", width=None, CLICOLOR_FORCE="1")
    assert re.fullmatch(link + "\n", pipe)
    assert not installed("ui", width=None, SSH_TTY="/dev/pts/0", no_bookmark=True)
    assert not installed("ui", width=None, SSH_CONNECTION="test", no_bookmark=True)
    local = installed("ui", "--json", width=None, SSH_CONNECTION="test")
    assert re.fullmatch(link, json.loads(local)["launch"])
    print("PASS installed terminal status, help, doctor and local dashboard with clean JSON and safe SSH pipes")


# Charlie has never used the agent. Two probes must not create it or an origin.
for _ in range(2):
    cold = doctor("charlie")
    assert cold["agent"] == "not_running" and cold["agent_version"] is None
    assert cold["ready"] and cold["issuer"] == "reachable"
    assert cold["listeners"] == {"ipv4": "tcp_reachable", "ipv6": "tcp_reachable"}
    assert cold["dashboard_certificate"] is None and cold["usage"] == {"runs": 0, "names": 0, "streams": 0, "control_streams": 0}
    assert cold["trust"]["valid"] and not any(cold["capabilities"].values())
print("PASS cold diagnostics verify both sockets without allocating a name or starting the agent")

# Only an explicit launch of the documented project should create Charlie's
# agent and reserve its hostname. A stop keeps the name, not the run.
fixture.native_example()
used = doctor("charlie")
assert used["agent"] == "reachable" and used["usage"]["names"] == 1
assert used["usage"]["runs"] == 0

# Bob retained his stopped checkout after the two-account fixture.
origin, headers = fixture.dashboard("bob")


def health():
    _, data = fixture.request(origin, "/api/state", headers=headers)
    return json.loads(data)["health"]


before = health()
report = doctor("bob")
assert report["ready"] and report["listeners"] == {"ipv4": "verified", "ipv6": "verified"}
assert report["agent_protocol"] == report["edge_protocol"] == report["protocol"]
assert report["cli_version"] == report["edge_version"] == report["issuer_version"] == report["agent_version"]
assert report["usage"]["runs"] == 0 and report["usage"]["names"] == 1
assert before["usage"]["streams"] == 0 and before["dashboard_certificate"]["state"] == "ready"
assert 1 <= before["usage"]["control_streams"] <= before["control_streams"] == 8
assert report["trust"]["sha256"] == before["trust_fingerprint"]
assert report["issuer_expires_at"] == before["issuer_expires_at"] > time.time()
human = fixture.run("bob", "parcela", "doctor")
assert report["trust"]["sha256"] in human and "TLS verified" in human and "sample" not in human
running = fixture.cli("bob", "up")
app = running["endpoints"][0]["url"]
try:
    check_terminal(running, origin, report["trust"]["sha256"])
    held = fixture.connect(app)
    held.request("GET", "/events")
    with held.getresponse() as events:
        assert events.readline().startswith(b"data:")
        change_limits(2, 17, 1)
        limited = doctor("bob")
        assert quotas(limited) == (2, 17, 1) and limited["usage"]["streams"] == 1
        assert limited["usage"]["runs"] == 1
        fixture.request(app, status=429)
        live = health()
        assert live["usage"]["streams"] == 1 and live["usage"]["control_streams"] >= 1
        assert "app stream limit" in limited["next"]
        assert events.readline().strip() == b"" and events.readline().startswith(b"data:")
    held.close()
    fixture.poll(lambda: doctor("bob")["usage"]["streams"] == 0)
    assert quotas(health()) == (2, 17, 1)

    # Check the same authenticated tab across the first new-policy pulse.
    # A fresh revision must not clear an otherwise healthy dashboard.
    change_limits(2, 17, 8)
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        updated = health()
        assert updated["agent_pid"] == before["agent_pid"]
        assert updated["revision"] > before["revision"] and quotas(updated) == (2, 17, 8)
        time.sleep(.05)
    assert quotas(doctor("bob")) == (2, 17, 8) and quotas(doctor("charlie")) == quotas(cold)
    # Lowering the run limit below current usage affects new admissions.
    # It must leave both existing runs and the dashboard available to stop them.
    def checkout(name, *command, success=True):
        path = fixture.home("bob").with_name(name)
        return json.loads(fixture.run("bob", "parcela", "--json", "-C", str(path), *command, success=success))

    for name in ("additional", "blocked"):
        path = fixture.home("bob").with_name(name)
        fixture.run("bob", "mkdir", "-m", "700", str(path))
        fixture.run("bob", "cp", str(fixture.home("bob") / "parcela.yaml"), str(path))
    second = checkout("additional", "up")
    try:
        change_limits(1, 17, 8)
        denied = checkout("blocked", "up", success=False)
        assert denied["error"] == "run_quota_exceeded", denied
        assert not (fixture.home("bob").with_name("blocked") / "setup-count").exists()
        assert health()["usage"]["runs"] == 2 and doctor("bob")["max_runs"] == 1
        fixture.request(second["endpoints"][0]["url"])
    finally:
        checkout("additional", "down", "--if-run", second["run"])
    assert fixture.cli("bob", "status")["run"] == running["run"]
    fixture.check_app("bob", running)
finally:
    change_limits(*quotas(before))
    fixture.cli("bob", "down", "--if-run", running["run"])
assert quotas(health()) == quotas(before)
print("PASS live limits reject new app streams and preserve the existing one and dashboard access")

# An unresponsive issuer retains its socket. Cached leaves should keep working.
pid = int(subprocess.check_output(["systemctl", "show", "-P", "MainPID", "parcela-issuer"]))
assert pid > 1
os.kill(pid, signal.SIGSTOP)
try:
    fixture.poll(lambda: doctor("bob")["issuer"] == "unavailable", seconds=4)
    blocked = doctor("bob")
    assert not blocked["ready"] and "issuer" in blocked["next"]
    assert blocked["issuer_expires_at"] is None and blocked["issuer_version"] is None
    assert blocked["listeners"] == {"ipv4": "verified", "ipv6": "verified"}
    assert health()["issuer"] == "unavailable"
finally:
    os.kill(pid, signal.SIGCONT)
fixture.poll(lambda: doctor("bob")["ready"], seconds=4)
assert health()["issuer"] == "reachable"
fixture.request(origin, "/api/logout", {}, headers=headers)
print("PASS a frozen issuer fails readiness with cached TLS intact and recovers without a restart")
