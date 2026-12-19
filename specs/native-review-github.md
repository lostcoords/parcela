# GitHub App reviewer client

**PARC-107 · Gate E remains closed.** The Linux x86-64 native library
implements the [reviewer contract](native-review-authority.md) through
[`GitHubApp`](../src/review/authority/github/app.rs). This component does
not install an App, open a listener, expose a CLI command or launch a guest.
The [B10–B12 release checks](native-ingress-contract.md#one-execution-path-for-pull-requests)
still require a consented private repository and a real deployment.

## Trust and credentials

The trusted review worker creates `GitHubApp::new(&policy, client_secret)`
and passes it to `Authority::new` with the same policy. Use a dedicated
GitHub.com App with **Metadata read** and **Pull requests read** on the
approved private repository. Register the exact control site's HTTPS
callback ending in `/github/callback`. Keep credentials and the control
site outside all project, preview and guest inputs.

The [GitHub App user flow](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app)
uses state bound to the peer and browser, and an S256 PKCE challenge.
The service consumes the state before exchange. It sends the original
verifier, client ID, secret, code, exact callback and repository ID in
a [form POST](https://docs.github.com/en/apps/creating-github-apps/writing-code-for-a-github-app/building-a-login-with-github-button-with-a-github-app)
to `https://github.com/login/oauth/access_token`. The client accepts a
GitHub App user bearer token with empty scope. It ignores refresh
credentials and never refreshes a session.

The user handle belongs to the issuing client instance. Only the trusted
service holds it. The stored client secret, verifier and user token are
zeroized on drop. This does not guarantee erasure of all HTTP, TLS or OS
buffers. No token, query, request body or provider error belongs in
diagnostics. The client does not use ambient CLI credentials. Source
reads require independent, repository-restricted installation credentials.
The user handle has no export, source or reporting interface.

## Evidence required on every check

GitHub can ignore the requested repository restriction during exchange.
Each access check therefore starts again with the authenticated user.
Each inspection, confirmation, boot check and renewal repeats both groups
of reads, without a conditional request or a cached decision.

| REST call on `api.github.com` | Required evidence |
| --- | --- |
| [Authenticated user](https://docs.github.com/en/rest/users/users#get-the-authenticated-user) | A positive numeric ID and a login safe for one path segment. The authority checks the ID against the reviewer allowlist. |
| [Repository](https://docs.github.com/en/rest/repos/repos#get-a-repository) | The pinned ID and owner/name, private visibility and the default branch. A rename requiring a redirect fails closed. |
| [Collaborator permission](https://docs.github.com/en/rest/collaborators/collaborators#get-repository-permissions-for-a-user) | The same numeric user ID and login. Accept `role_name=maintain` with legacy `permission=write`, or `admin` in both fields. A write permission alone is insufficient. GitHub aggregates grants across sources. |
| [Pull request](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request) | The requested number, immutable ID, author, state, draft flag, base branch, two commit IDs and the pinned private repository on each side. |
| [Reviews](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request) | A complete chronological list for this PR with distinct review IDs, submitters, submission times, states and exact commit IDs. Preserve GitHub's order, including ties. The latest review by this reviewer must approve the exact head. |

Request `per_page=100` once. Reject any
[pagination link](https://docs.github.com/en/rest/using-the-rest-api/using-pagination-in-the-rest-api),
a 101st item, reversed timestamps, pending or unknown states, duplicate
authorization fields, or missing evidence. Returned URLs are compared as
data. IDs must be positive integers representable exactly by a browser.
A failed pull or review read invalidates outstanding decisions for that PR,
including decisions in another browser. A failed membership check revokes
the affected control session. The authority still enforces author,
default-branch, reviewer, consent and launch restrictions.

## Limits and verification

The [HTTPS adapter](../src/review/authority/https.rs) uses Rustls with the
bundled WebPKI roots, direct TCP on port 443 and a fixed set of request
paths. It ignores environment proxies, follows no redirects, rejects
partial or compressed responses and pins
[REST version 2026-03-10](https://docs.github.com/en/rest/about-the-rest-api/api-versions).
OAuth and REST credentials go to separate hosts. The transport has no
fallback and never retries a request.

| Resource | Bound |
| --- | --- |
| OAuth, user, repository, permission, PR and reviews | 16 KiB, 32 KiB, 128 KiB, 32 KiB, 1 MiB and 8 MiB of response body respectively |
| HTTP framing | 96 headers, 32 KiB of parsed fields and an additional wire allowance of 128 KiB plus one sixteenth of the body limit for TLS and framing |
| Concurrency | Eight active calls and two outstanding DNS lookups per process. A blocked resolver retains its slot and receives only a fixed public hostname. |
| Time | Nine seconds for exchange, nine shared across the three access calls and nine shared across both pull calls. DNS, connect, TLS and all reads count against the same group deadline. |

Run the synchronous client outside the edge and its cancellation path.
The authority enforces the 20-second suspend-aware lease from the start of
a check. Keep the previous deadline active during renewal. Separate REST
reads cannot provide an atomic snapshot or instant notice of external
changes. Rate limits, service errors and stalled reads can end access.

```sh
cargo test --offline --locked --features native --lib -- review::authority
```

The wire fixture binds an ephemeral loopback port and verifies TLS against
an in-memory test root. Only test builds can replace the address or root.
Tests use synthetic identities, tokens, metadata and DNS delays. They cover
PKCE exchange, permission and repository changes, complete reviews,
revocation across sessions, malformed HTTP, wrong hostnames, resolver
saturation and slow TLS or body delivery. They do not verify live GitHub
authorization, production DNS or CA reachability, rate limits, external
revocation latency, browser isolation or VM teardown.
