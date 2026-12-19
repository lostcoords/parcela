# Browser approval for a shared workspace

Gate E remains closed. This is a test of the native edge using a local
driver and disposable certificates. Neither installed CLI starts this flow.
The [B2 and B4 contract](native-ingress-contract.md#boundary-review)
also requires an authenticated dashboard and an independently verified
network peer.

## What the visitor sees

1. A top-level page visit offers **Request access**. No application
   content is sent. Loading an image, API call or WebSocket cannot start a
   request. The page has no scripts, original URL, account details or
   remote resources.
2. Clicking the button creates a five-minute request. Compare the two
   groups of four characters with the owner over a trusted channel.
   The code identifies the request for comparison. Possessing it cannot
   authorize a browser. A denial ends this request.
3. Once the owner approves the exact request, **Open app** exchanges
   the pending browser cookie for access to this publication on this
   peer. The app opens at its root. The private cookie is withheld from
   the application and cleared by expiry. Revocation takes effect at the
   edge even if the browser retains an old cookie.

The owner receives the seconds left for comparison separately from the
seconds left for browser access. A request can expire in five minutes
while approval would grant access until the end of a one-hour share.

The edge requires the exact Origin, navigation destination, same-origin
Fetch Metadata and a [user activation signal](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Sec-Fetch-User)
on the two empty form submissions. A client missing those signals cannot
complete the flow. They supplement the owner's decision and the private
cookie. They do not identify the person. The edge keeps digests of random
tokens in memory. It sets a host-only [Secure, HttpOnly, SameSite=Strict
cookie](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Set-Cookie),
refuses duplicate management cookies and marks all shared responses
private and non-cacheable. Application scripts can still read application
data in their own origin. Revocation cannot erase delivered content.

## Reproduce the fixture

Use the prerequisites from [native release evidence](native-ingress-evidence.md).
Run these commands with an isolated Linux browser installation and NSS
tools. The fixture uses throwaway profiles and an explicitly selected
loopback test port. There is no global trust change.

```sh
cargo build --locked --features native --example native-ingress
node tests/fixtures/hmr/check-pairing.mjs target/debug/examples/native-ingress
```

On 19 December 2026, Chromium 155 and Brave 156 each passed with two clean
profiles. A denied browser could not reach the app. After two approvals,
revoking the first closed its WebSocket and event stream within the
two-second assertion while the second still fetched data. The timer starts before the owner command and
includes both the acknowledgment and the observed end of both streams.
The first Chromium and Brave runs measured 12–19 ms for the individual
and whole-share decisions. Conditional GET, Range, HEAD, history, offline
and refresh checks did not return new application data after denial.
A deliberately installed worker still supplied an old local response. The
second browser lost both streams on withdrawal. The previous cookies failed on a new
publication at the same URL. The upstream saw its own cookie and no
management cookies or private paths. The driver sent the owner decisions
over a pipe. This does not verify an installed owner dashboard, tailnet
identity, trust distribution or revocation from a second physical device.
