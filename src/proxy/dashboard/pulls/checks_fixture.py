"""In Rust tests only, exercise the real signing and publishing code offline."""
import http.client
import json
import os
from pathlib import Path


class Fixture:
    def __init__(self, host, timeout):
        assert host == "api.github.com" and timeout == 4
        self.log = Path(os.readlink("/proc/self/fd/0")).with_name("checks.log")
        self.status = 200

    def request(self, method, path, body, headers):
        auth = headers["Authorization"]
        value = json.loads(body) if body else None
        if path == "/app/installations/6/access_tokens":
            assert method == "POST" and auth.startswith("Bearer ey")
            assert value == {"repository_ids": [123], "permissions": {"checks": "write"}}
            self.reply = {"permissions": value["permissions"], "token": "offline"}
            return
        assert auth == "Bearer offline"
        if path == "/repos/acme/shop":
            assert method == "GET"
            self.reply = {"id": 123, "full_name": "acme/shop"}
            return
        if path == "/installation/token":
            assert method == "DELETE"
            self.status = 204
            with self.log.open("a") as output:
                output.write("revoked\n")
            return
        head = "b" * 40
        events = self.log.read_text().splitlines() if self.log.exists() else []
        run = 100 + sum(line.startswith("POST ") for line in events)
        if method == "POST":
            assert path == "/repos/acme/shop/check-runs"
            assert value["head_sha"] == head and value["name"] == "Parcela preview"
            run += 1
        else:
            assert method == "PATCH" and path == f"/repos/acme/shop/check-runs/{run}"
            assert "head_sha" not in value
        with self.log.open("a") as output:
            output.write(f"{method} {run} {value.get('conclusion', value['status'])}\n")
        self.reply = {"id": run, "head_sha": head, "app": {"id": 33}}

    def getresponse(self):
        return self

    def read(self, limit):
        return json.dumps(self.reply).encode()[:limit]

    def close(self):
        pass


http.client.HTTPSConnection = Fixture
