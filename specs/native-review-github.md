# GitHub App reviewer client

**PARC-107 · Gate E remains closed.** The Linux x86-64 native library
implements the [reviewer contract](native-review-authority.md) through
[`GitHubApp`](../src/review/authority/github/app.rs). This component does
not install an App, open a listener, expose a CLI command or launch a guest.
The [B10–B12 release checks](native-ingress-contract.md#one-execution-path-for-pull-requests)
still require an independently approved private PR and a real deployment.

The optional [Linux inbox service](native-review-control.md#install-the-inbox-in-a-disposable-machine)
loads the App identity and private credentials when it starts. It cannot
provision an App or request launch access.

## Trust and credentials

The trusted review worker creates `GitHubApp::new(&policy, client_secret)`
and passes it to `Authority::new` with the same policy. Use a dedicated
GitHub.com App with **Metadata read** and **Pull requests read** on the
approved private repository. Add **Contents read** for an authorized source
export. There is no Checks write or webhook requirement. Register the exact control site's HTTPS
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
including decisions in another browser. Process a changed head, base,
author, PR identity, state or draft flag before waiting for reviews. A new
default branch invalidates decisions for the previous branch. A confirmed
role loss revokes that actor's sessions. A public or mismatched repository
invalidates every session. A fork head affects only the named pull request.
An unconfirmed membership check ends the calling session. The authority still enforces author,
default-branch, reviewer, consent and launch restrictions.

## Cancellation and token warnings

The [control service](native-review-control.md) passes an absolute deadline
and the applicable session, decision and Stop signals into reviewer reads.
It releases the authority lock before calling GitHub. Cancelling one review
interrupts its TLS read without treating the interruption as evidence that
another browser lost its approval. A peer disconnect removes outstanding
challenges and sessions. Completion of an older callback cannot restore them.

`TokenIssue` distinguishes an unknown issuance from an unknown revocation.
The service journal records a fixed diagnostic. It never includes provider
payloads. An uncertain reply discards the result even during Stop. Source
preparation retains the outcome in the [launch audit](native-review-budget.md).
An inbox failure needs no launch record.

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

## Installation credentials

Call `installation.bind(&authority)` for each operation. The account,
repository ID, slug, control host and GitHub App must match. An installation
read can invalidate a decision but cannot authorize one. A contradictory
repository in the token grant, the repository checks, the base or the
same-repository head ends all sessions. The inbox also compares each
observed pull with current approvals before rendering any title. Only
reviewer checks can renew a lease.

The [installation client](../src/review/installation.rs) accepts a pinned
account, control site, repository ID and name, App client ID, installation
ID and private key. Only the review service holds this key. Use an App
dedicated to a single repository with selected access and no write grants.
Keep the OAuth client secret separate. Never place either in a worktree,
build image, browser or application environment.

The service signs a short-lived
[App JWT](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-json-web-token-jwt-for-a-github-app)
and asks GitHub for an
[installation token](https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app)
limited to the numeric repository ID and one read permission plus metadata.
Reject other repositories, broader grants, nonprivate evidence and an
unexpected lifetime. On each operation, attempt
[revocation](https://docs.github.com/en/rest/apps/installations#revoke-an-installation-access-token)
even on read or scope failure. Require HTTP 204 before returning a result.
An unreadable issuance reply can leave a token outstanding until GitHub
expires it. The client reports uncertainty and cannot retry that launch.

| Operation | Authority and result |
| --- | --- |
| Refresh the [inbox](../src/review/installation/inbox.rs) | An explicit request for the enrolled account uses `pull_requests: read`. Read the private repository before and after the [open list](https://docs.github.com/en/rest/pulls/pulls#list-pull-requests). Require one complete page of at most 100 items. Render titles as text. Build links locally. Drafts, forks and deleted source repositories get no control link. |
| Check a reviewer | Only the signed-in user's token can supply reviewer evidence. A listing or installation token cannot authorize a guest. |
| Prepare [source](native-review-source.md) | After consent and slot reservation, use `contents: read`. Bind the account, ID and name to the manifest and launch. A failed operation ends that decision. |

## Source reads

The [object reader](../src/review/source/github/objects.rs) uses
[commits](https://docs.github.com/en/rest/git/commits#get-a-commit),
[nonrecursive trees](https://docs.github.com/en/rest/git/trees#get-a-tree)
and [blobs](https://docs.github.com/en/rest/git/blobs#get-a-blob).
Verify the private repository before the first object and again after
each object, before parsing its bytes. Metadata is a separate observation.
GitHub cannot make a set of REST calls atomic. Each GET has a five-second
limit within the original approval window. Stop, logout and a failed
clock check interrupt pending reads, including DNS, TCP and TLS setup
before requesting an installation token. After dispatch, drain
its bounded response only to recover the token for revocation. Cleanup
has its own three-second budget.

Signed commits need the original verification payload and signature.
Preserve the final newline as a continuation of the
[Git signature header](https://git-scm.com/docs/gitformat-signature).
Do not use a provider's verification flag as proof of object identity.
For unsigned commits, use only the reported names, dates, parents and
message. Reject any reconstructed object whose Git ID differs. Some
ordinary commits cannot be reproduced from REST fields. One unsigned
Contents API revision in the test repository failed this check. The check
kept rejecting it. A [second synthetic revision](https://github.blog/changelog/2021-09-13-a-simpler-api-for-authoring-commits/)
provided an exact signed payload. Large exports may exceed API quotas or
the preparation window. No ref lookup, archive fallback, credential refresh
or unverified checkout is allowed.

## Private repository check

Run `scripts/check-native-review-github /absolute/test-directory` on an
authorized Linux x86-64 machine with a prepopulated Cargo cache. This
optional check reads a disposable synthetic repository. It creates and
revokes short-lived tokens and consumes GitHub API quota. It does not
write to the repository, authorize a reviewer, reserve a slot or boot a VM.

Use a directory owned by the test user with mode 0700. All four files
must be private regular files, mode 0600 or 0400 with one link.

| File | Contents |
| --- | --- |
| `app.json` | App registration with its `client_id` |
| `installation.id` | Decimal ID of the one-repository installation |
| `github.pem` | The test App RSA private key |
| `github-fixture.json` | A private fixture record described below |

The required JSON fields are `synthetic` set to true, numeric `repository`,
`author` and `pull`, `slug` in the form `owner/parcela-private-review-fixture-NAME`,
and full Git IDs `base`, `head`, `root`, `preview` and `page`. By default the only
open PR must be the pinned non-draft PR against `main` with no reviews.
The last three IDs identify
the head tree, its final `preview` subtree and the sole `index.html` file
under that directory. Use these UTF-8 contents with LF after each line.

```html
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Parcela private review</title>
<h1>Private review fixture 97</h1>
<p>This synthetic page belongs to the approved preview revision.</p>
</html>
```

### Optional second PR

Keep the first PR open and unreviewed. In the same disposable personal
repository, use two consenting people with separate GitHub accounts.

1. A collaborator makes a distinct commit on a new branch from the pinned
   `main` base, reproducing the first PR's exact file tree. The collaborator
   opens a non-draft PR against `main` from that branch in the same repository.
2. The owner who opened the first PR independently reviews the second
   PR and submits an approval on its exact head. Leave only these two PRs open.
3. Add an `approved` object to `github-fixture.json`. Set `pull` to the second
   PR number, `pull_id` to its immutable numeric ID, `author` to the
   collaborator's numeric user ID, `reviewer` to the first author's numeric
   user ID, `review_id` to that approval's numeric ID and `head` to the full
   second commit ID. Run the same check.

The second PR must share the pinned base, tree and inert page. The check
reads both PRs, verifies both sets of objects and requires the pinned
approval to be the reviewer's latest review on the second PR. A replacement
approval needs a new review ID. This proves only what the installation
can read. It checks no current reviewer permissions, signs nobody in and
cannot authorize an export or launch. B10–B12 remain unverified.

### Recorded single-PR evidence

At `49c3033e` on 19 December 2026 UTC, the private fixture passed in
17.63 seconds. The client verified one listing, unchanged revisions,
an unapproved PR ineligible for its author, both signed commits, both
trees, the fixed page and three revocations. The test binary received
only the private directory path in its environment. The live PR supplies
two reasons to deny launch. Independent self-review refusal is covered
by the synthetic approval tests. No reviewer signed in or approved the
fixture. The private network, peer, browser and VM remain separate proofs.
