"""Installed account proof inside the networkless Docker fixture only."""
import importlib
import json
import os
from pathlib import Path
import shutil
import signal
import ssl
import sys

import compose_controls
import compose_probes

guest = importlib.import_module("native-accounts")
MANIFEST = """version: 1
project: samples
ports: [cache]
hooks:
  setup:
    depends_on: [dependencies]
    command: |
      set -eu
      test -n "$PARCELA_COMPOSE_WRITER_ID"
      test "$(docker exec "$PARCELA_COMPOSE_READER_ID" /usr/bin/cat /data/value)" = available
      printf '%s\\n' "$PARCELA_COMPOSE_READER_ID" >> "$PARCELA_DATA_DIR/reader-id"
      printf 'setup\\n' >> setup-count
services:
  web:
    depends_on: [dependencies]
    command: |
      set -eu
      test "$(cat "$PARCELA_DATA_DIR/reader-id")" = "$PARCELA_COMPOSE_READER_ID"
      exec /usr/bin/python -u /native-app.py
    http: {healthcheck: /}
  dependencies:
    compose:
      file: compose.yaml
      services: [reader, writer]
"""
STOP = """    stop: |
      set -eu
      printf 'attempt\\n' >> stop-count
      test -f permit-stop
      test "$(docker exec "$PARCELA_COMPOSE_READER_ID" /usr/bin/cat /data/value)" = available
"""
COMPOSE = """services:
  writer:
    image: parcela-fixture:offline
    network_mode: none
    command: [/usr/bin/bash, -c, "printf available >/data/value; exec /usr/bin/sleep 900"]
    volumes: [items:/data]
  reader:
    image: parcela-fixture:offline
    network_mode: none
    command: [/usr/bin/sleep, '900']
    volumes: [items:/data:ro]
volumes:
  items: {}
"""


def cli(path, *command, success=True):
    selector = ["-C", str(path)] if path else []
    data = guest.run("alice", "env", "DOCKER_HOST=unix:///run/must-not-use.sock",
                     "DOCKER_CONTEXT=must-not-use", "/usr/local/bin/parcela", "--json",
                     *selector, *command, success=success)
    return json.loads(data)


def docker(*args):
    return guest.run("alice", "docker", *args).strip()


def context(other=False):
    machine = "unix:///run/docker.sock"
    rootless = f"unix:///run/user/{Path('/home/alice').stat().st_uid}/docker.sock"
    host = rootless if Path("/test-rootless").exists() != other else machine
    return json.dumps({"DOCKER_HOST": host})


def owned(path, content):
    path.write_text(content)
    path.chmod(0o600)
    shutil.chown(path, "alice", "alice")


def prepare(name):
    source = Path("/home/alice") / name
    source.mkdir(mode=0o700)
    shutil.chown(source, "alice", "alice")
    owned(source / "parcela.yaml", MANIFEST)
    owned(source / "compose.yaml", COMPOSE)
    owned(source / "compose.override.yaml", "unsupported: must-not-load\n")
    owned(source / ".env", "DOCKER_HOST=unix:///run/must-not-use.sock\n")
    private = Path(cli(source, "init", "--inputs")["environment_file"])
    assert "compose_context" in cli(source, "up", success=False)["error"]
    owned(private, context())
    return source


def resource(workspace):
    filename = Path("/home/alice/.local/share/parcela/resources") / (workspace + ".json")
    assert filename.stat().st_mode & 0o777 == 0o600
    return json.loads(filename.read_text())


def inventory(workspace):
    return resource(workspace)["compose"]


def verify_data(status, location, ids):
    workspace = status["workspace"]
    home = Path("/home/alice/.local/share/parcela/workspaces") / workspace / "data"
    installation = Path(status["environment_file"]).parent / "data"
    data, unused = (home, installation) if location == "home" else (installation, home)
    record = resource(workspace)
    assert status["data_location"] == location and Path(record["data"]) == data
    assert not unused.exists() and (data / "reader-id").read_text() == ids["reader"] + "\n"
    assert record["compose"]["observed"]["containers"] == ids


def verify(source, status):
    assert status["ready"] and not status["shares"]
    assert (source / "setup-count").read_text() == "setup\n"
    project = inventory(status["workspace"])
    assert project["program"]["active"]["run"] == status["run"]
    assert project["project"] == "parcela-" + status["workspace"].replace("-", "")
    ids = project["observed"]["containers"]
    assert set(ids) == {"reader", "writer"}
    containers = json.loads(docker("container", "inspect", *ids.values()))
    for item in containers:
        assert item["State"]["Running"] and item["HostConfig"]["NetworkMode"] == "none"
        assert not item["HostConfig"]["PortBindings"] and not item["NetworkSettings"]["Ports"]
        assert item["Mounts"][0]["Name"] == project["project"] + "_items"
    response, body = guest.request(status["endpoints"][0]["url"])
    assert response.status == 200 and json.loads(body)["url"] == status["endpoints"][0]["url"]
    return ids


def rejected_start():
    checkout = prepare("rejected")
    invalid = COMPOSE.replace(
        '[/usr/bin/bash, -c, "printf available >/data/value; exec /usr/bin/sleep 900"]',
        '[/usr/bin/nonexistent]',
    )
    assert invalid != COMPOSE
    owned(checkout / "compose.yaml", invalid)
    for _ in range(2):
        error = cli(checkout, "up", success=False)["error"]
        assert "compose_start" in error and "Docker rejected dependency writer" in error, error
        guest.poll(lambda: not cli(checkout, "status")["active"])
        status = cli(checkout, "status")
        assert not status["cleanup_failed"] and not (checkout / "setup-count").exists(), status
        project = inventory(status["workspace"])
        assert project["program"]["active"] is None
        ids = project["observed"]["containers"]
        reader, writer = json.loads(docker("inspect", ids["reader"], ids["writer"]))
        assert reader["State"]["Status"] == "exited", reader["State"]
        assert not writer["State"]["Running"] and not docker("ps", "-q")
    print("PASS a rejected start stops its running sibling without setup or a stranded lease", flush=True)


def changed_before_stop(source, ids, private):
    marker = source / "stop-count"
    for file, code in [(source / "compose.yaml", "compose_changed"),
                       (source / "parcela.yaml", "plan_changed"),
                       (private, "environment_changed")]:
        current = cli(source, "up")
        assert verify(source, current) == ids
        before = marker.read_text()
        original = file.read_text()
        owned(file, context(other=True) if file == private else original + "# drift\n")
        error = cli(source, "down", "--if-run", current["run"], success=False)["error"]
        assert "cleanup_failed" in error and code in error, error
        status = cli(source, "status")
        assert status["active"] and status["cleanup_failed"] and not status["ready"], status
        assert marker.read_text() == before
        assert inventory(current["workspace"])["program"]["active"]["run"] == current["run"]
        assert all(item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
        owned(file, original)
        stopped = cli(source, "down", "--if-run", current["run"])
        assert not stopped["active"] and stopped["state"] == "stopped", stopped
        assert marker.read_text() == before + "attempt\n"
        assert all(not item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
    print("PASS first stop checks the live manifest, Compose file and private inputs before releasing a hook", flush=True)


def exercise():
    rejected_start()
    compose_probes.exercise(sys.modules[__name__])
    config = Path("/home/alice/.config/parcela/config.yaml")
    guest.run("alice", "mkdir", "-p", "-m", "700", config.parent)
    assert not config.exists() and not config.is_symlink()
    owned(config, "version: 1\ndata_location: home\n")
    a = prepare("left")
    settings = a / "compose.yaml"
    owned(settings, COMPOSE.replace("    command:", "    ports: ['5432']\n    command:"))
    assert "compose_config" in cli(a, "up", success=False)["error"]
    assert not (a / "setup-count").exists() and not docker("ps", "-q")
    owned(settings, COMPOSE)
    guest.CHECKOUT = "left"
    origin, headers = guest.dashboard("alice")
    item = cli(a, "status")
    api = "/api/workspaces/" + item["workspace"]
    _, body = guest.request(origin, api + "/plan", headers=headers)
    plan = json.loads(body)
    assert plan["compose_file"] == "compose.yaml" and b"docker compose up" not in body
    command = {"action": "up", "params": {"digest": plan["digest"]}}
    guest.request(origin, api + "/prepare", {"revision": item["revision"], "command": command},
                  headers=headers, status=409)
    assert not (a / "setup-count").exists() and not docker("ps", "-q")
    print("PASS owner-only context, dashboard start refused and no published ports before setup", flush=True)
    if Path("/test-rootless").exists():
        # Only this disposable guest has an account manager. The Docker
        # socket still answers while new systemd scopes are unavailable.
        bus = Path(f"/run/user/{a.stat().st_uid}/bus")
        assert bus.is_socket()
        held = bus.with_name("test-paused-bus")
        assert not held.exists()
        bus.rename(held)
        try:
            failure = cli(a, "up", success=False)["error"]
            assert "compose_context" in failure and "D-Bus" in failure, failure
            assert not docker("ps", "-q") and not (a / "setup-count").exists()
        finally:
            held.rename(bus)
        guest.poll(lambda: not cli(a, "status")["active"])
        print("PASS idle rootless daemon cannot start containers without the account manager bus", flush=True)
    first = cli(a, "up")
    ids = verify(a, first)
    verify_data(first, "home", ids)
    owned(config, "version: 1\ndata_location: installation\n")
    b = prepare("right")
    config.unlink()
    compose_controls.exercise(sys.modules[__name__], origin, headers, first)
    second = cli(b, "up")
    other = verify(b, second)
    verify_data(second, "installation", other)
    assert first["name"] == second["name"] and first["workspace"] != second["workspace"]
    assert not set(ids.values()).intersection(other.values())
    docker("exec", ids["writer"], "/usr/bin/bash", "-c", "printf mine >/data/only-here")
    docker("exec", other["reader"], "/usr/bin/bash", "-c", "test ! -e /data/only-here")
    print("PASS two same-label HTTPS workspaces use independent private Compose volumes before setup", flush=True)
    os.kill(first["owner_pid"], signal.SIGKILL)
    guest.poll(lambda: cli(a, "status")["owner_pid"] not in (None, first["owner_pid"]))
    recovered = cli(a, "status", "--wait")
    assert recovered["run"] == first["run"] and verify(a, recovered) == ids
    verify_data(recovered, "home", ids)
    assert verify(b, cli(b, "status")) == other
    print("PASS owner crash recovers the same running dependencies without setup replay", flush=True)
    os.kill(recovered["owner_pid"], signal.SIGKILL)
    stopped = cli(a, "down", "--if-run", first["run"])
    assert stopped["state"] == "stopped" and not stopped["active"] and not stopped["release_pending"]
    assert not inventory(first["workspace"])["program"]["active"]
    verify_data(stopped, "home", ids)
    assert "run_changed" in cli(a, "down", "--if-run", first["run"], success=False)["error"]
    print("PASS immediate stop after owner loss adopts and releases the exact run once", flush=True)
    assert verify(b, cli(b, "status")) == other
    private = Path(first["environment_file"])
    owned(private, context(other=True))
    assert "compose_changed" in cli(a, "up", success=False)["error"]
    guest.poll(lambda: not cli(a, "status")["active"])
    owned(private, context())
    owned(settings, COMPOSE.replace("available", "different"))
    failure = cli(a, "up", success=False)["error"]
    assert "compose_changed" in failure, failure
    guest.poll(lambda: not cli(a, "status")["active"])
    owned(settings, COMPOSE)
    owned(a / "parcela.yaml", MANIFEST.replace("    http:", STOP + "    http:"))
    again = cli(a, "up")
    assert verify(a, again) == ids and again["run"] != first["run"]
    verify_data(again, "home", ids)
    assert docker("exec", ids["reader"], "/usr/bin/cat", "/data/only-here") == "mine"
    assert "run_changed" in cli(a, "down", "--if-run", first["run"], success=False)["error"]
    print("PASS pinned home data, Compose IDs and volume bytes survive changed defaults, recovery and restart", flush=True)
    error = cli(a, "down", "--if-run", again["run"], success=False)["error"]
    assert "cleanup_failed" in error and "Compose dependencies" in error, error
    assert all(item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
    for file, changed, original in [(settings, COMPOSE + "# drift\n", COMPOSE), (private, context(other=True), context())]:
        owned(file, changed)
        error = cli(a, "down", "--if-run", again["run"], success=False)["error"]
        assert "cleanup_failed" in error and "unfinished stop" in error, error
        assert inventory(first["workspace"])["program"]["active"]["run"] == again["run"]
        assert all(item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
        owned(file, original)
    assert (a / "stop-count").read_text().splitlines() == ["attempt"]
    owned(a / "permit-stop", "yes")
    stopped = cli(a, "down", "--if-run", again["run"])
    assert not stopped["active"] and stopped["state"] == "stopped", stopped
    assert (a / "stop-count").read_text().splitlines() == ["attempt", "attempt"]
    assert all(not item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
    print("PASS failed host stop retries against the same verified containers before shutdown", flush=True)
    changed_before_stop(a, ids, private)
    owned(a / "parcela.yaml", MANIFEST)
    assert verify(a, cli(a, "up")) == ids
    docker("container", "stop", "--timeout", "1", ids["reader"])
    guest.poll(lambda: not cli(a, "status")["active"], seconds=24)
    assert all(not item["State"]["Running"] for item in json.loads(docker("inspect", *ids.values())))
    assert verify(b, cli(b, "status")) == other
    b.rename(b.with_name("missing"))
    assert cli(None, "-w", second["workspace"], "down", "--if-run", second["run"])["state"] == "stopped"
    assert not docker("ps", "-q")
    print("PASS lost dependency stops its graph and checkout-independent stop preserves data", flush=True)


def recover(phase):
    a = Path("/home/alice/left")
    marker = a / "checked-stop"
    if phase == "activate":
        check = '''    stop: |
      set -eu
      echo invoked >> checked-stop
      test "$(cat "$PARCELA_DATA_DIR/reader-id")" = "$PARCELA_COMPOSE_READER_ID"
      test "$(docker info --format '{{.ID}}')" = "$(cat expected-daemon)"
      docker inspect "$PARCELA_COMPOSE_READER_ID" >/dev/null
'''
        owned(a / "expected-daemon", docker("info", "--format", "{{.ID}}"))
        owned(a / "parcela.yaml", MANIFEST.replace("    http:", check + "    http:"))
        active = cli(a, "up")
        verify(a, active)
        return
    if phase == "denied":
        run = cli(a, "status")["run"]
        error = cli(a, "down", "--if-run", run, success=False)["error"]
        assert "cleanup_failed" in error and not marker.exists(), error
    guest.poll(lambda: cli(a, "status")["cleanup_failed"], seconds=20)
    active = cli(a, "status")
    assert active["active"] and not active["ready"]
    if phase == "denied":
        assert not docker("ps", "-aq")
        for _ in range(5):
            response = cli(a, "down", "--if-run", active["run"], success=False)
            assert "cleanup_failed" in response["error"] and "Docker engine changed" in response["error"], response
        assert not docker("ps", "-aq") and not marker.exists()
        assert inventory(active["workspace"])["program"]["active"]["run"] == active["run"]
        print("PASS five consecutive exact stop retries retain the lease after a daemon swap", flush=True)
        return
    assert phase == "settle"
    stopped = cli(a, "down", "--if-run", active["run"])
    assert not stopped["active"] and not stopped["cleanup_failed"] and not docker("ps", "-q")
    assert inventory(active["workspace"])["program"]["active"] is None
    assert marker.read_text().splitlines() == ["invoked"]
    assert "run_changed" in cli(a, "down", "--if-run", active["run"], success=False)["error"]
    assert (a / "setup-count").read_text() == "setup\n"
    print("PASS only the original daemon and reviewed run release interrupted cleanup", flush=True)


if __name__ == "__main__":
    assert os.geteuid() == 0 and "parcelavm" in Path("/proc/cmdline").read_text().split()
    assert os.listdir("/sys/class/net") == ["lo"] and Path(__file__) == Path("/native-compose.py")
    guest.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    if len(sys.argv) == 1:
        exercise()
    else:
        recover(sys.argv[1])
