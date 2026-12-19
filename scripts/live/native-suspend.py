#!/usr/bin/python3 -IBu
"""Exercise installed native HTTPS across two ACPI S3 cycles in a diskless guest."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import http.client
import json
import os
from pathlib import Path
import signal
import socket
import ssl
import subprocess
import sys
import time
from urllib.parse import urlsplit


# TLS can report a closed transport on either send or receive. Exclude
# timeouts and other SSL failures. A silent stream is never a clean drain.
CLOSED = (BrokenPipeError, ConnectionResetError, ssl.SSLEOFError)


def require_guest():
    if not (sys.argv[0] == "/check" and os.geteuid() == 0 and os.getppid() == 1
            and "parcelasuspend" in Path("/proc/cmdline").read_text().split()
            and Path("/sys/class/dmi/id/product_name").read_text().strip() == "ParcelaNativeSuspend"
            and os.listdir("/sys/class/net") == ["lo"]):
        sys.exit("requires the disposable Parcela native suspend guest")


def install():
    os.environ.update(PATH="/usr/local/bin:/usr/bin", HOME="/root", PARCELA_NO_TRUST="1",
                      PARCELA_NO_UPDATE="1", DO_NOT_TRACK="1", NO_COLOR="1")
    for path in ("/var/tmp", "/var/lib", "/var/log", "/usr/local/bin"):
        Path(path).mkdir(parents=True, exist_ok=True)
    for path in ("/tmp", "/var/tmp"):
        os.chmod(path, 0o1777)
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    for module in ("/inet_diag.ko", "/tcp_diag.ko"):
        if Path(module).exists():
            subprocess.run(["insmod", module], check=True)
    subprocess.run(["useradd", "-m", "alice"], check=True)
    policy = Path("/root/policy.yaml")
    policy.write_text("""schema: 1
local: {port: 32443}
backend: {first: 38300, last: 38331}
accounts: [{login: alice}]
""")
    installed = json.loads(subprocess.check_output(
        ["/opt/parcela/staging/parcela", "install", "--policy", policy], timeout=40))
    assert installed["changed"] and installed["audiences"] == ["loopback"]
    accounts.TRUST = ssl.create_default_context(cafile="/etc/parcela/root.crt")
    project = accounts.home("alice")
    accounts.run("alice", "mkdir", "-m", "700", project)
    accounts.run("alice", "sh", "-c", 'printf "%s" "$1" > "$2"', "sh",
                 accounts.MANIFEST, project / "parcela.yaml")
    return accounts.cli("alice", "up")


def suspend():
    require_guest()
    power = Path("/sys/power")
    (power / "mem_sleep").write_text("deep")
    assert "[deep]" in (power / "mem_sleep").read_text(), "guest requires ACPI S3"
    before = time.clock_gettime(time.CLOCK_BOOTTIME)
    active = time.monotonic()
    (power / "state").write_text("mem")
    resumed = time.monotonic()
    slept = time.clock_gettime(time.CLOCK_BOOTTIME) - before - (resumed - active)
    assert slept > 6, f"insufficient guest sleep {slept:.3f}s"
    return slept, resumed


@contextmanager
def websocket(origin, role):
    with closing(accounts.connect(origin)) as connection:
        sock = connection.sock
        sock.sendall((f"GET /sleep-websocket?{role} HTTP/1.1\r\nHost: {urlsplit(origin).netloc}\r\n"
                      f"Origin: {origin}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
                      "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        with sock.makefile("rb") as channel:
            assert channel.readline().startswith(b"HTTP/1.1 101 ")
            headers = http.client.parse_headers(channel)
            assert headers["Sec-WebSocket-Accept"] == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
            assert channel.read(6) == b"\x81\x04live"
            yield sock, channel


def tail(stream):
    # Require actual closure. A timeout or any subsequent payload fails.
    data = bytearray()
    try:
        while part := stream.read(1):
            data.extend(part)
            assert len(data) < 64
    except http.client.IncompleteRead as error:
        data.extend(error.partial)
    except CLOSED:
        pass
    return bytes(data)


def send_after_wake(sock, data):
    try:
        sock.sendall(data)
    except CLOSED:
        pass


def finish_upload(upload):
    send_after_wake(upload.sock, b"b")
    try:
        return upload.getresponse().status
    except CLOSED:
        return None


def finish_websocket(sock, channel):
    # A masked, single-character WebSocket frame on the old channel.
    mask = os.urandom(4)
    send_after_wake(sock, b"\x81\x81" + mask + bytes([mask[0] ^ ord("x")]))
    return tail(channel)


def curl_h2(origin):
    # curl and nghttp2 come from the signed bootstrap. Require HTTP/2 on
    # the wire because --http2 alone permits a downgrade during ALPN.
    return ["curl", "--disable", "--silent", "--show-error", "--http2", "--noproxy", "*",
            "--max-time", "18", "--cacert", "/etc/parcela/root.crt",
            "--resolve", f"{urlsplit(origin).netloc}:127.0.0.1"]


@contextmanager
def h2_events(origin, role):
    command = [*curl_h2(origin), "--no-buffer", "--include", f"{origin}/sleep-h2-events?{role}"]
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as client:
        try:
            assert client.stdout.readline().split() == [b"HTTP/2", b"200"]
            assert http.client.parse_headers(client.stdout)["Content-Type"] == "text/event-stream"
            assert client.stdout.readline() == b"data: live\n" and client.stdout.readline() == b"\n"
            yield client
        finally:
            if client.poll() is None:
                client.kill()


def finish_h2_events(client):
    data, error = client.communicate(timeout=4)
    # Require a stream reset (CURLE_HTTP2_STREAM) with the expected reason.
    assert client.returncode == 92 and b"CANCEL" in error, (client.returncode, data, error)
    return data


def fresh_h2(origin, role):
    command = [*curl_h2(origin), "--output", "/dev/null", "--write-out",
               "%{http_version} %{response_code}", f"{origin}/wake/{role}/h2"]
    status = subprocess.check_output(command, timeout=4)
    assert status == b"2 503", status


def tcp_state(sock):
    if sock is None or sock.fileno() < 0:
        return "closed"
    return sock.getsockopt(socket.IPPROTO_TCP, socket.TCP_INFO, 1)[0]


def reused_request(kept, role):
    kept.request("GET", f"/wake/{role}/reused")
    refused = kept.getresponse()
    assert refused.status == 503 and not refused.read(), refused.status


def cycle(run, app_pid, role):
    project = accounts.home("alice")
    origin = run["endpoints"][0]["url"]
    pid = run[role + "_pid"]
    status = Path(f"/proc/{pid}/status")

    def stopped():
        return "State:\tT (stopped)" in status.read_text()

    start = time.monotonic()
    with (closing(accounts.connect(origin)) as kept, closing(accounts.connect(origin)) as stream,
          closing(accounts.connect(origin)) as upload, websocket(origin, role) as (sock, channel),
          h2_events(origin, role) as h2, ThreadPoolExecutor(max_workers=7) as clients):
        kept.request("GET", "/")
        response = kept.getresponse()
        assert response.status == 200 and json.loads(response.read())["pid"] == app_pid
        assert kept.sock is not None
        stream.request("GET", f"/sleep-events?{role}")
        events = stream.getresponse()
        assert events.status == 200 and events.readline() == b"data: live\n" and events.readline() == b"\n"
        upload.request("POST", f"/sleep-upload?{role}", b"a", {"Content-Length": "2"})
        accounts.poll((project / f"{role}-upload-started").exists, seconds=2)
        os.kill(pid, signal.SIGSTOP)
        try:
            accounts.poll(stopped, seconds=1)
            state = tcp_state(kept.sock)
            slept, resumed = suspend()
            awake = tcp_state(kept.sock)
            # Start every probe before waiting on any response. A blocked
            # request must not postpone the other writes until revocation.
            ws = clients.submit(finish_websocket, sock, channel)
            post = clients.submit(finish_upload, upload)
            sse = clients.submit(tail, events)
            h2_stream = clients.submit(finish_h2_events, h2)
            reused = clients.submit(reused_request, kept, role)
            fresh = clients.submit(accounts.request, origin, f"/wake/{role}/ipv6", status=503, ipv6=True)
            h2_request = clients.submit(fresh_h2, origin, role)
            try:
                reused.result()
            except Exception as error:
                now = time.monotonic()
                error.add_note(f"{role} S3 {slept:.3f}s, active {now - start:.3f}s, "
                               f"wake {now - resumed:.3f}s, kept TCP states {state}/{awake}/{tcp_state(kept.sock)}, "
                               f"edge PID {original}/{int(subprocess.check_output(edge))}")
                raise
            fresh.result()
            h2_request.result()
            h2_tail = h2_stream.result()
            sse_tail, ws_tail, upload_status = sse.result(), ws.result(), post.result()
            drain = time.monotonic() - resumed
            assert drain < 1.5 and time.monotonic() - start < 4 and stopped(), drain
            accounts.request(origin, f"/wake/{role}/final", status=503)
        finally:
            os.kill(pid, signal.SIGCONT)
    current = accounts.cli("alice", "status", "--wait")
    for key in ("workspace", "run", "owner_pid", "agent_pid"):
        assert current[key] == run[key], (key, current[key], run[key])
    assert current["endpoints"][0]["url"] == origin
    assert accounts.check_app("alice", current) == app_pid
    for kind in ("events", "h2-events", "websocket", "upload"):
        accounts.poll((project / f"{role}-{kind}-closed").exists, seconds=3)
    upstream = [kind for kind in ("client-frame", "upload")
                if (project / f"{role}-expired-{kind}").exists()]
    leaked = project / f"{role}-wake-requests"
    assert not leaked.exists(), leaked.read_text()
    if sse_tail or h2_tail or ws_tail or upstream or upload_status not in (None, 503):
        print(f"FAIL {role} S3 {slept:.3f}s, SSE {sse_tail!r}, H2 {h2_tail!r}, WSS {ws_tail!r}, "
              f"upload status {upload_status}, upstream {upstream} in {drain:.3f}s")
        return False
    print(f"PASS {role} stalled, S3 {slept:.3f}s, HTTP/1.1 and HTTP/2 GETs 503 with no app request, "
          "SSE on both protocols, WSS and upload closed "
          f"in {drain:.3f}s without expired bytes, same run and app recovered")
    return True


if __name__ == "__main__":
    require_guest()
    sys.path.insert(0, "/root")
    import accounts

    print(f"\nGUEST {os.uname().release} {subprocess.check_output(['systemctl', '--version'], text=True).splitlines()[0]}")
    run = install()
    edge = ["systemctl", "show", "-P", "MainPID", "parcela-edge"]
    original = int(subprocess.check_output(edge))
    assert original > 1
    app_pid = accounts.check_app("alice", run)
    project = accounts.home("alice")
    accounts.request(run["endpoints"][0]["url"], "/wake/control/check")
    assert (project / "control-wake-requests").read_text().splitlines() == ["/wake/control/check"]
    checks = [cycle(run, app_pid, role) for role in ("agent", "owner")]
    assert accounts.cli("alice", "down", "--if-run", run["run"])["state"] == "stopped"
    accounts.request(run["endpoints"][0]["url"], status=503)
    # Recheck after down to catch any delivery delayed until a later renewal.
    assert set(project.glob("*-wake-requests")) == {project / "control-wake-requests"}
    assert int(subprocess.check_output(edge)) == original
    assert all(checks), "expired stream bytes crossed the edge"
    print("PARCELA-NATIVE-SUSPEND-COMPLETE")
