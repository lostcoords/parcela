"""Run with cargo test --features native --lib status_contract -- --include-ignored."""
import json
import sys
from pathlib import Path

import fastjsonschema


schema = Path(__file__).resolve().parents[1] / "specs/schema/status-v1.json"
validate = fastjsonschema.compile(json.loads(schema.read_text()))
samples = json.load(sys.stdin)
for sample in samples.values():
    validate(sample)
validate([])

ready = samples["ready"]
unpublished = samples["unpublished"]
row = samples["list"][0]
service = row["services"][0]
endpoint = row["endpoints"][0]
share = row["shares"][0]
validate(dict(ready, diagnostics={"checks": [{"state": "ok"}]}))
validate(dict(row, ports={"token": 31003}))
no_code = {k: v for k, v in service.items() if k != "exit_code"}
validate(dict(row, services=[dict(no_code, exit_issue="status_unavailable")]))
for issue in ("probe_incomplete", "http_stopped"):
    validate(dict(row, services=[dict(service, exit_code=0, exit_issue=issue)]))
validate(dict(row, shares=[dict(share, audience="tailnet", url="https://demo.tail.example")]))
domain = dict(share, audience="tailnet", state="published", url="https://demo.dev.example")
for state in ("ready", "renewal_pending"):
    validate(dict(row, shares=[dict(domain, certificate={"state": state, "expires_at": 1900000000})]))
validate(dict(unpublished, state="ready", ready=True, endpoints=[dict(endpoint, route="published")]))


def reject(value):
    try:
        validate(value)
    except fastjsonschema.JsonSchemaValueException:
        return
    raise AssertionError(f"unexpectedly valid status: {value}")


reject({"schema": 1, "worktrees": []})
reject([row, dict(row, schema=2)])
reject(dict(samples["pending"], run=None))
reject(dict(samples["uncertain"], shares=[share]))
reject(dict(samples["history"], shares=[share]))
reject(dict(unpublished, state="ready", ready=True))
reject(dict(ready, application_ready=False))
reject(dict(row, services=[dict(service, exit_code="7")]))
reject(dict(row, services=[dict(service, exit_issue="status_unavailable")]))
reject(dict(row, services=[dict(no_code, exit_issue="http_stopped")]))
reject(dict(row, services=[dict(service, exit_code=0, exit_issue="unknown")]))
reject(dict(row, endpoints=[dict(endpoint, transport="lan")]))
reject(dict(row, endpoints=[dict(endpoint, remote_verified=True)]))
reject(dict(row, shares=[dict(share, audience="public")]))
reject(dict(row, shares=[dict(domain, certificate={"state": "renewal_pending"})]))
reject(dict(row, shares=[dict(domain, certificate={"state": "unknown", "expires_at": 1})]))
reject(dict(row, shares=[dict(share, url=share["url"] + "?token=value")]))
reject(dict(row, shares=[{k: v for k, v in share.items() if k != "expires_at"}]))
reject(dict(row, shares=[dict(share, visitors=[])]))
reject(dict(row, services=[dict(service, command="secret")]))
reject(dict(row, diagnostics={"detail": [{"control_token": "secret"}]}))
reject(dict(row, launch="secret"))
reject(dict(row, credentials={}))
reject(dict(row, data_proof="secret"))
reject(dict(row, endpoints=[dict(endpoint, peer="visitor")]))
reject(dict(row, accounts=[]))
