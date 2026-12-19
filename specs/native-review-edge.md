# Private review routing · B10 and B11

The optional `private-ingress` library can route an approved browser through the
existing embedded device. The [installed inbox](native-review-control.md#install-the-inbox-in-a-disposable-machine)
uses the exact control name only. Guest routes are exercised in isolated
launch tests. Project configuration cannot enable either path.
No additional TCP listener, Service registration or public URL is required.
The [control service](native-review-control.md) receives authenticated Unix
connections from the edge. It keeps GitHub access outside the edge account.

## Operator and adapter responsibilities

1. Configure `tailnet::Listener` with operator domains. Before sharing the
   listener, call `reviews("review.control.example", None)` for an inbox.
   For an isolated launch test pass `Some("apps.preview.example")` as the
   second argument. This reserves a one-label wildcard for guest traffic.
   The examples are placeholders. The two sites must use different registrable
   domains. Neither can share one with a trusted app zone. The edge uses the
   Public Suffix List bundled in the optional `psl` dependency. Keep the list
   current when updating the build. Neither review site can occupy a
   `ts.net` name. Only mutually trusted frontend code and disposable data
   can share a preview site. A fresh host does not prevent sibling-domain
   cookie writes or browser code from sending data elsewhere.
2. Provision private DNS for the exact control host. Supply `Reviews::coverage`
   with the device listener's `Certificates::operator` cache, an exact control
   assignment, `None` for previews and the pinned trust store. A launch test
   additionally provisions wildcard DNS and passes `Some` with a
   `Scope::Children` assignment for the dedicated wildcard. The edge
   requires the preview certificate policy to match the configured mode.
   Keep the lease returned by `Coverage::control().await` for the lifetime
   of this control service. Missing coverage blocks dispatch.
3. Call `Reviews::approve` only for a monitored private node, user, current
   incarnation and authorized account. The approval has a fresh peer UUID.
   Check `Reviewer::account()` and `Reviewer::control()` against the trusted
   [review policy](native-review-authority.md) and use `Reviewer::id()` for
   browser identity. Recreate the peer evidence on each transport accept.
   On loss call `Reviewer::revoke()`, expire the peer's login state and stop
   the guest. Reapproval requires a newer incarnation. Stopping the listener
   invalidates all its approvals. A new listener cannot reuse old evidence.
4. Pass verified device streams to `accept_device_with_reviews`. It preserves
   the dashboard callback and its reserved capacity. The review callback
   receives a reviewer and a bounded GET or POST after device destination,
   SNI, ALPN and HTTP authority checks. POST requires the exact control
   Origin. The controller still owns sign-in, CSRF, reviewer authorization,
   account selection and explicit consent. Never pass guest bytes to this
   callback. An ordinary app grant confers no review privilege.

## Coverage checks

The edge looks up the absolute control name or exact allocated preview
name through the operator's resolver. It requires one to sixteen answers,
all enrolled device addresses. The issuer checks file ownership and mode,
the key, the entire chain, validity, trust and the requested name. The edge
publishes only the verified result in the matching SNI slot. It performs
the lookup and reads on at most eight blocking workers. Each check gets
three seconds. Cancellation or timeout discards late results.

The worker repeats both checks five seconds after each success. Failure,
expiry or evidence older than twelve seconds ends access. Explicit
withdrawal signals the workers. They also check for lost coverage every
200 ms. A fresh control slot cannot revive an old connection or grant.
Keep the operator's certificate issuance and renewal job separate. The
edge reloads the configured files and never contacts a public CA. The
operator must establish DNS ownership and verify resolution from the
reviewer's network. The edge observes the device's resolver only.

## One launch

Reserve the durable [machine slot](native-review-budget.md) first. Use the
confirmed operation and session UUIDs with `Reviewer::launch`. Before boot,
obtain `Coverage::launch(&reviewer, &launch.name(), operation).await`.
This checks the exact allocation and the live control lease on the same
listener. Hold both leases and watch `revoked()` independently of any
provider work. Losing preview coverage retires that route. Losing control
coverage also closes dependent previews. Supply the resulting HTTPS
origin to the [guest](native-review-channel.md). The opaque
name has a fresh 16-character Base32 suffix. The listener consumes the
operation ID once and retires the name even if preparation fails. These
tombstones live in memory. The trusted service must enforce durable operation
identity and crash recovery across restarts.

Start the edge check before contacting the provider. After boot, a fresh
positive decision capped at the control deadline and the matching sealed
guest channel can activate `Launch::ready_private`. The claim stays inside
the edge. Deliver the ticket once via a form POST from the trusted site to
the exact HTTPS preview host at `/_parcela/admit`. No URL bearer or guest
request is involved in the exchange. The ticket expires within 60 seconds.
The host-only browser cookie remains bound to the live peer and launch.

Renew the five-second route lease with heartbeats and recheck reviewer
authorization before the 20-second deadline. Neither extends the five-minute
launch limit. Watch peer and login revocations independently of provider
calls. Await `Preview::withdraw` to drain before destroying the guest and
releasing capacity. Previously delivered browser code can keep running.

## Isolated checks

Run `cargo test --locked --features private-ingress --lib ingress::` with
isolated state. The tests use real TLS over connected Unix sockets, synthetic
private stream metadata, synthetic DNS for reserved `.test` names,
temporary operator certificates, in-memory roots and a synthetic guest.
They cover separate site assignment, stale peer rejection, HTTP/1.1 and
HTTP/2 control authority, concurrent ticket redemption, strict origin and
cookie checks, revocation of an event stream and an upgraded WebSocket,
and an unaffected ordinary app. Coverage tests exercise mixed DNS answers,
untrusted chains, certificate rotation and expiry, cancelled and overdue
lookups, and replacement of a control slot.

A separate SDK test exercises `Device::review_peer` with isolated peers.
It requires affirmative online evidence for the exact node, user and
incarnation. Losing that evidence between polls ends the old incarnation.
Neither check proves live operator DNS, certificate rotation on a deployed
device, a real GitHub review or installation.
The [B10–B12 release checks](native-ingress-contract.md#one-execution-path-for-pull-requests)
remain separate.
