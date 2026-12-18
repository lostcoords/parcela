"""Bounded GitHub web flow. Credentials travel only on the helper's private pipes."""
import base64
import hashlib
import http.client
import json
import sys


def authorize(request):
    verifier = request["verifier"].encode("ascii")
    if "code" not in request:
        return {"challenge": base64.urlsafe_b64encode(hashlib.sha256(verifier).digest()).decode().rstrip("=")}
    client = http.client.HTTPSConnection("github.com", timeout=5)
    try:
        client.request("POST", "/login/oauth/access_token", json.dumps({
            "client_id": request["client_id"],
            "client_secret": request["client_secret"],
            "code": request["code"],
            "code_verifier": request["verifier"],
            "redirect_uri": request["redirect_uri"],
        }), {"Content-Type": "application/json", "Accept": "application/json", "User-Agent": "Parcela"})
        response = client.getresponse()
        data = response.read(16385)
        if response.status != 200 or len(data) > 16384:
            raise ValueError()
        return {"token": json.loads(data)["access_token"]}
    finally:
        client.close()


try:
    print(json.dumps(authorize(json.load(sys.stdin))))
except Exception:
    sys.exit(1)

