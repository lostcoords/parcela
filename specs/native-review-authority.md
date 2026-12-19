# Reviewer authorization

**B10 · Gate E stays closed.** The [authorization core](../src/review/authority.rs)
validates one private repository per trusted control site. The tests use a
synthetic [GitHub client](../src/review/authority/github.rs). There is no live
provider transport or installed review service here. Listing PRs and optional
check reporting remain separate from launch authority. See the
[review contract](native-ingress-contract.md#one-execution-path-for-pull-requests).

## Sign in on the control site

Reserve a dedicated HTTPS control name outside the preview site. The edge
must authenticate the private peer and match the destination, SNI and HTTP
authority before dispatch. Assign a new peer UUID when that authenticated
binding changes. Never derive it from a header or reuse a previous connection's
authority. The separate loopback fixture accepts only `review.localhost` on
an explicit test port.

1. On explicit sign-in call `begin`. Send the returned host-only, Secure,
   HttpOnly, SameSite=Lax cookie on the control site and redirect the browser
   to the [GitHub App user flow](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app).
   The random browser cookie, state and verifier are independent. Keep the
   verifier server-side. Only the [S256 challenge](https://datatracker.ietf.org/doc/html/rfc7636#section-4)
   goes to the authorization endpoint.
2. Accept a top-level GET to the exact registered HTTPS URL ending in
   `/github/callback`. Supply the reserved origin and unmodified request
   target to `callback`. It requires one state, one code, the original peer
   and one matching login cookie. The service consumes the challenge before
   exchange. The entire exchange and access check must finish within five
   minutes of sign-in. Suppress query logging, use `Cache-Control: no-store`
   and `Referrer-Policy: no-referrer`, clear the short login cookie, then
   redirect to a clean control URL.
3. The App client exchanges the code with the same redirect, client ID,
   repository ID and original verifier. Keep its user handle in memory.
   GitHub may ignore the repository restriction if access is unavailable.
   Verify the [authenticated user](https://docs.github.com/en/rest/users/users#get-the-authenticated-user)
   and [repository](https://docs.github.com/en/rest/repos/repos#get-a-repository)
   independently. Require the pinned repository ID and owner/name, private
   visibility, an allowlisted numeric reviewer ID and a permission record for
   that same ID. Use [the exact assigned role](https://docs.github.com/en/rest/collaborators/collaborators#get-repository-permissions-for-a-user).
   Only `maintain` and `admin` qualify. The legacy `permission` field folds
   maintainers into `write`.
4. Issue only the returned Strict session cookie to the browser. Sessions
   expire within 15 minutes. Call `prune` during idle maintenance. Bind
   inspection, confirmation and logout to same-origin POST requests. Clear
   the session cookie on logout. Dropping the service or replacing policy
   invalidates its sessions.

The transport must reject malformed, incomplete or ambiguous GitHub
responses, use bounded requests and never fall back to a local CLI login.
Keep the App key, OAuth responses, cookies and launch credentials out of
logs and the guest. Use independently scoped
[installation tokens](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app)
for approved source reads and any other installation operation. The
reviewer client has no source export or check-write API.

## Confirm and keep checking

The controller supplies the SHA-256 of the pinned boot manifest and the
immutable version of the trusted source policy. Change the version whenever
the permitted source scope changes. Render the corresponding scope, exact
revisions and review details as inert text. Explain that scripts run in the
reviewer's own browser and obtain explicit consent for that revision.

| Step | Decision |
| --- | --- |
| Inspect | Fetch fresh membership, [pull metadata](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request) and [chronological reviews](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request). Require an open, non-draft, same-repository PR against the default branch, an allowlisted author distinct from the reviewer and the reviewer's latest approval for the exact head. Require a complete result of at most 100 reviews. |
| Confirm | Consume the one-use offer from the same browser session within 60 seconds. Recheck all pins including PR and review IDs, author, base, head, image and scope. A changed approval needs a fresh decision. |
| Reserve | Pass the returned approval immediately to the [machine budget](native-review-budget.md). On busy, discard the launch. Never queue or retry the decision. |
| Boot | Call `before_boot` once with the verified peer and actual trusted inputs within 60 seconds of confirmation. Recheck the reviewer and all pins before giving the VM any source. |
| Deliver | Call `recheck` after boot before issuing any [preview ticket](native-ingress-urls.md#where-the-app-actually-starts). The check must finish before the previous deadline. Only a serving launch can be live. |

Run the synchronous provider calls outside the edge and its cancellation
path. Start each check before contacting GitHub. While reserved,
`valid_until` is the consent deadline. From boot onward it caps authority
at 20 seconds from `checked_at`, the session deadline and the five-minute
guest deadline, whichever comes first. Both times use Linux
`CLOCK_BOOTTIME`. Cap the edge lease at that absolute deadline. Keep the
old deadline active during renewal. A slow response consumes its own
budget. Failed, expired and stopped launches cannot be reopened.

A fresh pull response in any control session is evidence for every
outstanding offer and launch of the same PR. Compare each reviewer's own
latest approval and revision with the pinned decision. A contradiction
permanently invalidates the affected decision, including when the new head
already has a different approval. Restoring an old head cannot resume an old
launch. Monitor `launch.revocation().revoked()` alongside the login signal
and the absolute deadline. Another PR remains independent.

The private transport monitor can call `revocation.revoke()` during a blocked
check. Observe `revocation.revoked()` independently, expire the peer's
pending challenges and sessions with `expire_peer`, close admission and
drain active streams before teardown. Treat any failed recheck or authority
loss the same way. External changes are visible only after detection.
Withdrawal cannot erase content already delivered to the reviewer.

## Verification

```sh
cargo test --offline --locked --features native --lib -- review::authority
```

The fixture exercises synthetic OAuth exchange, callback replay, malformed
or duplicate inputs, wrong peers and browsers, policy changes, stale approval,
expired decisions, explicit stop, logout, stream loss and restart. Deadline
tests advance a private test clock. No GitHub account or network is used.
Still required are the deployed private callback, real GitHub App and
repository permissions, signed-in reviewers, actual revocation and drain
timings, and end-to-end browser and VM acceptance under B10 through B12.
