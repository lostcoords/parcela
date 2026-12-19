# Reviewer authorization

**B10 · Gate E stays closed.** The [authorization core](../src/review/authority.rs)
validates one private repository per trusted control site. The
[GitHub App adapter](native-review-github.md) handles user authentication
and fresh reviewer evidence. The [installed review service](native-review-control.md#install-the-inbox-in-a-disposable-machine)
can sign in and list PRs. It cannot boot a VM.
The read-only inbox and optional check reporting are independent of consent. See the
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
| Boot | Use [the staged inputs](native-review-source.md#broker-sequence) and call `Prepared::before_boot` once with the verified peer within 60 seconds of confirmation. It rechecks the reviewer and all pins. Only `Authorized::start` can commit a start and release the handles. |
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
outstanding challenges and sessions with `expire_peer`, close admission and
drain active streams before teardown. Treat any failed recheck or authority
loss the same way. External changes are visible only after detection.
Withdrawal cannot erase content already delivered to the reviewer.

## Verification

```sh
cargo test --offline --locked --features native --lib -- review::authority
```

Unit tests exercise synthetic OAuth exchange, callback replay, malformed
or duplicate inputs, wrong peers and browsers, policy changes, stale approval,
expired decisions, explicit stop, logout, stream loss and restart. These
deadline tests advance a private clock.

### Browser, authorization and guest together

Run [the disposable KVM browser check](native-review-channel.md#direct-browser-handoff-in-a-disposable-guest)
once with each Linux browser. The trusted fixture accepts a fixed synthetic
repository and no project inputs. Playwright intercepts the authorization
navigation locally. The browser resolver blocks external destinations.
The test provider supplies a one-use code associated with the requested
challenge. The [offline client](../examples/native_review/control.rs)
checks the verifier, code, client ID, repository ID and redirect URL.
The browser sends its actual login cookie and state to the local HTTPS
callback and receives a Strict session cookie. The test removes the
interceptor before measuring the preview navigation.

The control page renders the exact server-side offer and requires a
separate checkbox for browser execution. Only the operation ID and consent
come from the form. The [controller](../examples/native-review-browser.rs)
uses the decision's run and session IDs and reserves capacity before issuing
the exact preview certificate. The browser checks the offered Git IDs,
selected directory, recipe and manifest pin. The controller rechecks
approval after sealing the [boot files and source](native-review-source.md)
and again after boot before sending a ticket. Each delivery check starts
at the edge before the provider call. The edge also caps the lease at the
authority's absolute boot-clock deadline.

The fixture tells the reviewer its 60-second watchdog starts with the boot
approval check. The script uses fresh directories for fourteen cases and
verifies an empty installation slot after each one.

| Case | Required observation |
| --- | --- |
| Stale after confirmation | An already approved replacement head cannot launch under the old consent. No emulator or ticket is created. |
| Stop after sealing | A second synthetic account cannot reserve or reconcile the occupied slot. Stop drops all sealed inputs and releases the unstarted reservation without a ticket. |
| Stop after approval | Stop interrupts the worker between fresh approval and durable start. The unstarted reservation is released. |
| Expiry before spawn | The approved worker stalls through the original 20-second deadline. Neither QEMU nor a ticket may be created. |
| Late attachment | Delay the approved worker for 18 seconds and the real guest preface for 3 seconds. Verify the running emulator is destroyed at the original deadline without a ticket. |
| Early Stop | The owner can stop a verified emulator during channel startup. The browser receives no ticket. |
| Crash | SIGKILL during a WebSocket and SSE closes both. Explicit recovery requires verified process exit. |
| Stop | PR 43 runs different verified bytes with no PR 42 file, SQLite row or environment marker from the crash case. A second signed-in browser cannot stop the guest or reuse its URL. The owner's Stop drains streams before release. |
| Access | A synthetic membership downgrade from maintain to write ends access. |
| Head and dismissal | A second control session observes a newly approved head or a dismissed review. The original preview closes without waiting for its next poll. |
| Peer and signal | Loss of the simulated private peer or a real SIGTERM closes admission and destroys the guest. |
| Expiry | Keep a WebSocket and SSE open and fetch the API 18 seconds after the last positive check. All traffic must end at the 20-second deadline plus drain time. |

On 19 December 2026, Chromium 155 and Brave 1.98.60 each passed all fourteen
cases on Linux x86-64 with KVM. These single-run observations include
verified exit for started guests and browser detection of both stream
closures for active previews. Startup expiry and late attachment are
measured from the worker's approval signal. Serving expiry starts with
the last positive check. Each includes the 20-second authorization window
and teardown time.

| Trigger | Chromium | Brave |
| --- | ---: | ---: |
| Stop after sealing | 206 ms | 109 ms |
| Stop after approval | 133 ms | 116 ms |
| Expiry before spawn | 20,396 ms | 20,376 ms |
| Late attachment | 20,403 ms | 20,395 ms |
| Stop during boot | 200 ms | 195 ms |
| Stop while serving | 159 ms | 165 ms |
| Access downgrade | 115 ms | 9 ms |
| Changed head | 150 ms | 165 ms |
| Dismissed review | 172 ms | 151 ms |
| Lost peer | 191 ms | 13 ms |
| SIGTERM | 236 ms | 85 ms |
| Expiry while serving | 20,126 ms | 20,098 ms |

The tests use real browsers, TLS and disposable QEMU guests on Linux under
one unprivileged OS user. The browser test uses synthetic GitHub and peer
identities. The [live App check](native-review-github.md#private-repository-check)
covers a separate unapproved private PR. Still required are the deployed
private callback, reviewer sign-in, real approval and loss of permission,
observed revocation delays and the Mac browser path. The separate
[control integration](native-review-control.md) tests real process and OS
account boundaries with simulated network and GitHub evidence. Keep B10
through B12 closed until the deployment checks independently pass.
