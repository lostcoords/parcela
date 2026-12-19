"""Active client in the disposable visitor namespace of scripts/check-native-lan."""

import http.client
import os
import socket
import ssl
import struct
import sys
from pathlib import Path

HOST = "web-shop-k4h7nv2q5z.local"
ADDRESS = "192.168.5.10"
APPROVED = "192.168.5.11"
PORT = 34577

if (os.readlink("/proc/self/ns/net") == os.environ["PARCELA_TEST_HOST_NETNS"]
        or Path.cwd() != Path("/tmp/work")):
    raise SystemExit("Run scripts/check-native-lan inside the isolated test environment")


def published(source=APPROVED):
    # Send a legacy unicast-response query on this link. Consult neither
    # Avahi's local cache nor a configured recursive nameserver.
    labels = HOST.encode().split(b".")
    qname = b"".join(bytes([len(label)]) + label for label in labels) + b"\0"
    query = struct.pack("!6H", 57, 0, 1, 0, 0, 0) + qname + struct.pack("!HH", 1, 1)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.settimeout(0.35)
        sock.bind((source, 0))
        sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(source))
        for _ in range(4):
            sock.sendto(query, ("224.0.0.251", 5353))
            try:
                data, sender = sock.recvfrom(4096)
            except TimeoutError:
                continue
            if (sender[1] == 5353 and data[:2] == query[:2] and qname in data
                    and socket.inet_aton(ADDRESS) in data):
                return True
    return False


def connect(source=APPROVED, name=HOST, alpn=True):
    ctx = ssl.create_default_context(cafile="ca.pem")
    if alpn:
        ctx.set_alpn_protocols(["http/1.1"])
    tcp = socket.create_connection((ADDRESS, PORT), 3, (source, 0))
    return ctx.wrap_socket(tcp, server_hostname=name)


def denied(**kwargs):
    try:
        with connect(**kwargs):
            raise AssertionError("private TLS unexpectedly accepted")
    except (ConnectionResetError, ConnectionRefusedError, ssl.SSLEOFError):
        pass


def request(status, token="", source=APPROVED, host=HOST, stream=False):
    with connect(source) as client:
        assert client.selected_alpn_protocol() == "http/1.1"
        path = "/stream" if stream else "/api"
        headers = [f"GET {path} HTTP/1.1", f"Host: {host}:{PORT}", "Connection: close",
                   f"X-Forwarded-For: {APPROVED}", "Tailscale-User-Login: forged"]
        if token:
            headers.append(f"Cookie: __Host-parcela-access={token * 32}")
        client.sendall(("\r\n".join(headers) + "\r\n\r\n").encode())
        response = http.client.HTTPResponse(client)
        response.begin()
        assert response.status == status, (response.status, status)
        if stream:
            assert response.read(4) == b"ping"
            Path("reading").touch()
            try:
                assert not response.read(1)
            except ConnectionResetError:
                pass


phase, = sys.argv[1:]
if phase == "first":
    assert published(), "no mDNS reply on visitor interface"
    request(403)
    request(403, "a", source="192.168.5.12")
    request(421, "a", host="elsewhere.local")
    request(204, "a")
    denied(source="192.168.6.11")
    denied(name="elsewhere.local")
    denied(alpn=False)
    print("PASS exact SNI, Host, ALPN, on-link subnet and source-bound browser grant")
elif phase == "bystander":
    assert not published("192.168.7.11"), "published on an unselected LAN"
elif phase == "stream":
    assert published()
    request(403, "a")
    request(200, "b", stream=True)
elif phase == "live":
    assert published()
    request(403)
elif phase == "gone":
    denied()
    assert not published(), "address advertised after withdrawal"
else:
    raise SystemExit("unknown probe")
