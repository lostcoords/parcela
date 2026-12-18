"""One bounded, outbound-only GitHub App update. The inherited key is stdin."""
import base64
import http.client
import json
import os
import subprocess
import sys
import time


# A preview does not certify code or run the repository's tests.
EVENTS = {
    "starting": (None, "Starting an offline preview"),
    "ready": (None, "Interactive preview opened in the private dashboard"),
    "captured": ("neutral", "Offline screenshot captured, VM stopped"),
    "ended": ("neutral", "Interactive preview ended"),
    "failed": ("failure", "Preview could not start or was interrupted"),
}


def encode(value):
    return base64.urlsafe_b64encode(value).rstrip(b"=")


def sign(app_id):
    now = int(time.time())
    claims = {"iat": now - 60, "exp": now + 300, "iss": str(app_id)}
    payload = encode(b'{"alg":"RS256","typ":"JWT"}') + b"." + encode(json.dumps(claims).encode())
    key = os.dup(0)
    try:
        signature = subprocess.run(
            ["/usr/bin/openssl", "dgst", "-sha256", "-sign", f"/proc/self/fd/{key}",
             "-passin", "pass:"],
            input=payload, capture_output=True, check=True, pass_fds=(key,), timeout=3,
        ).stdout
    finally:
        os.close(key)
    return (payload + b"." + encode(signature)).decode("ascii")


def request(token, method, path, data=None):
    # No redirects, environment proxies, browser cookies or ambient gh credentials.
    api = http.client.HTTPSConnection("api.github.com", timeout=4)
    try:
        api.request(method, path, None if data is None else json.dumps(data), {
            "Authorization": "Bearer " + token,
            "Content-Type": "application/json",
            "Accept": "application/vnd.github+json",
            "User-Agent": "Parcela",
        })
        response = api.getresponse()
        if response.status == 204:
            return None
        if response.status not in (200, 201):
            raise ValueError("request failed")
        return json.loads(response.read(131072))
    finally:
        api.close()


def publish(app_id, installation, pin, head, event, run=None):
    slug, repo_id = pin.split("#")
    repo_id = int(repo_id)
    conclusion, title = EVENTS[event]
    if (run is None) != (event == "starting"):
        raise ValueError("wrong check state")
    grant = request(sign(app_id), "POST", f"/app/installations/{installation}/access_tokens", {
        "repository_ids": [repo_id], "permissions": {"checks": "write"},
    })
    token = grant["token"]
    try:
        permissions = grant["permissions"]
        if (permissions.get("checks") != "write" or permissions.get("metadata", "read") != "read"
                or permissions.keys() - {"checks", "metadata"}):
            raise ValueError("unexpected permissions")
        repo = request(token, "GET", f"/repos/{slug}")
        if repo["id"] != repo_id or repo["full_name"].lower() != slug.lower():
            raise ValueError("repository changed")
        body = {"status": "in_progress", "output": {
            "title": title, "summary": "This check reports preview availability only. "
            "It does not run tests or approve changes."
        }}
        if conclusion:
            body.update(status="completed", conclusion=conclusion)
        path = f"/repos/{slug}/check-runs"
        if run is None:
            body.update(name="Parcela preview", head_sha=head)
            check = request(token, "POST", path, body)
        else:
            check = request(token, "PATCH", f"{path}/{run}", body)
        if (check["head_sha"] != head or check["app"]["id"] != app_id
                or (run is not None and check["id"] != run)):
            raise ValueError("unexpected check")
        return int(check["id"])
    finally:
        # A revocation outage must not lose a newly created check ID.
        try:
            request(token, "DELETE", "/installation/token")
        except Exception:
            pass


if __name__ == "__main__":
    try:
        _, app, installation, pin, head, event, *run = sys.argv
        print(publish(int(app), int(installation), pin, head, event, *(int(n) for n in run)))
    except Exception:
        # Never print the token, key, request body or third-party diagnostics.
        sys.exit(1)
