# Private review routing · B10 and B11

The optional `private-ingress` library can route an approved browser through the
existing embedded device. This is an isolated candidate. The installed device,
dashboard, released CLI and project configuration do not enable review routes.
There is no additional listening socket, Service registration or public URL.

## Operator and adapter responsibilities

1. Configure `tailnet::Listener` with operator domains. Before sharing the
   listener, call `reviews("review.control.example", "apps.preview.example")`.
   The first name is exact. The second is the suffix of a one-label wildcard.
   The examples are placeholders. The two sites must use different registrable
   domains. Neither can share one with a trusted app zone. The edge uses the
   Public Suffix List bundled in the optional `psl` dependency. Keep the list
   current when updating the build. Neither review site can occupy a
   `ts.net` name. Only mutually trusted frontend code and disposable data
   can share a preview site. A fresh host does not prevent sibling-domain
   cookie writes or browser code from sending data elsewhere.
2. Before boot, verify that private DNS for the control host and the actual
   launch name reaches only the enrolled embedded device. Provision independent
   operator certificate scopes for the exact control name and preview children.
   Verify the key, chain, name, trust roots and expiry before use. Load a slot
   for each exact SNI in the listener resolver. Renew it off the request path,
   withdraw on lost coverage and remove each retired slot by its binding.
   The routing library accepts the listener's resolver. It cannot establish
   DNS ownership, perform this preflight or renew operator certificates.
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

## One launch

Reserve the durable [machine slot](native-review-budget.md) first. Use the
confirmed operation and session UUIDs with `Reviewer::launch`. Supply the
resulting HTTPS origin to the [guest](native-review-channel.md). The opaque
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
private stream metadata, in-memory certificate roots and a synthetic guest.
They cover separate site assignment, stale peer rejection, HTTP/1.1 and
HTTP/2 control authority, concurrent ticket redemption, strict origin and
cookie checks, revocation of an event stream and an upgraded WebSocket,
and an unaffected ordinary app.

This does not verify operator DNS, certificate rotation on a deployed
device, SDK peer monitoring, GitHub, KVM, physical browsers or installation.
The [B10–B12 release checks](native-ingress-contract.md#one-execution-path-for-pull-requests)
remain separate.
