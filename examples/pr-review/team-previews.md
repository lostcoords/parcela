# Who owns a preview on a shared machine?

Alice and Bob can both run a project named `shop`. Alice can also let Bob review
her running app. Bob visiting her link does not give him Alice's shell, create
a second checkout or transfer ownership of the environment.

Use [manual dashboard review](README.md#build-a-private-review-image) for
personal reviews. The experimental team viewer runs independently under a
[dedicated Linux account](../team-server). Both paths use the same approval,
source verification and offline guest code. The team viewer adds its own
login, queue and private Unix socket. All accounts use one installed binary.

## Personal work today

| Intent | Action | Who can reach the app |
| --- | --- | --- |
| Keep this run on the host | `parcela up --detach --no-share` | Processes on the same machine, including other local accounts |
| Open the app on a phone over Wi-Fi | `parcela up --detach --lan` | Approved browsers on the selected LAN, plus local access |
| Send Bob a link over the team network | `parcela up --detach --domain alice.example.com --domain-port 1480` | Anyone the front proxy admits, subject to browser approval and app sign-in |
| Publish through the machine's Tailscale Serve configuration | `parcela up --detach --tailscale` | Devices allowed to reach that Serve endpoint |

For an active environment use `parcela restart --detach` with the desired
flags. A plain restart keeps the current routes. Inspect the next start with
`parcela sharing` and the running environment with `parcela status --current`.

A fresh installation publishes nothing beyond loopback. Account defaults
can share primary checkouts. Previews inherit defaults only with
`sharing.previews` enabled. A domain listener stays on loopback, but the
operator's front proxy can make the app reachable over the network. This
works even when Parcela reports both LAN and Tailscale Serve disabled.
Keep the underlying app bound to loopback too. An app listening on all
interfaces can bypass the proxy.

The personal domain identifies the **owner**. A visitor reaches the actual
development app and can perform any action it accepts. For sensitive apps,
enable `parcela config set sharing.pair_domains true` before starting the
run. Approve a specific browser with `parcela devices approve ID` after
checking the ID with the visitor. A domain approval lasts up to 12 hours
and ends on restart. It cannot protect a separate Serve or direct backend
URL. Use the app's own authentication for named users and roles.
[Shared machines](https://parcela.run/docs/shared-machines) covers pairing
and the private dashboard.

The [App inbox](README.md#list-pull-requests-on-linux) can already fetch a
snapshot on demand. It cannot establish the identity of a human reviewer.

## Experimental team viewer

**Linux x86_64 only.** Use one process, dedicated OS account and state
directory per pinned private repository. Public repositories are rejected. The queue holds the 20 most recently updated
open PRs. It refreshes once per minute. A failed poll withdraws access and
cancels affected jobs. Duplicate polls preserve the current room only while
the PR, base, head and eligibility remain unchanged.

Give the team viewer its own Tailscale Service when its audience differs
from the developers sharing personal apps. The [sharing specification](../../specs/sharing.md)
uses the existing node and a separate destination for the viewer.
Check the reviewer's identity and repository access before returning any
project information.

The diagram below shows the alternative for a trusted team with one shared
IP and front Caddy. A network grant to TCP 443 covers every hostname there.

```mermaid
flowchart TD
  Browser["Team browser"] -->|"Tailnet HTTPS 443"| Edge["Host Caddy"]
  Edge -->|"*.alice.example.com"| Alice["Alice · 127.0.0.1 port 1480"]
  Edge -->|"*.bob.example.com"| Bob["Bob · 127.0.0.1 port 1481"]
  Edge -->|"review.example.com"| Gate["Review UI · private Unix socket"]
  Gate -->|"Authenticated reviewer"| Queue["parcela · approval queue"]
  Queue -->|"Read PR and publish checks"| GitHub["GitHub App"]
  Queue -->|"Approved revision only"| VM["Disposable VM · app and browser"]
  Gate -->|"Authorized frames and input"| VM
```

Start with **one trusted viewer origin**, such as
`https://review.example.com/acme/shop/pull/42`. The route resolves to an
immutable repository ID and PR number. The page shows the reviewed SHA and
opens a session bound to the exact run. Guest scripts never execute on this
origin. The app and browser stay together inside the VM. A link carries no
credential. A new commit invalidates the old session, even at the same URL.

| Principal | Allowed actions |
| --- | --- |
| Contributor or agent | Open a PR, request review, read the GitHub check |
| Authenticated team member with repository access | View the check and request read-only frames for an approved revision |
| Authorized reviewer | Approve an exact revision, confirm a launch, control the guest, approve one read-only observer, stop a preview |
| Review service | Verify policy, fetch pinned inputs, enforce quotas, start and destroy guests, update the check |
| Guest | Serve the approved app to its isolated browser with no host mounts, credentials or external network |

### Operator setup

1. Prepare an unprivileged, non-login account with its own home and KVM
   access. Keep it out of sudo, Docker, developer worktrees and developer
   credentials. Build a [trusted offline image](README.md#build-a-private-review-image)
   and install the same Linux guest prerequisites as for local previews.
   The viewer also needs GitHub CLI, Python 3 and OpenSSL.
2. Configure the [GitHub App inbox](README.md#list-pull-requests-on-linux)
   for the pinned repository. Use a read-only installation restricted to
   that repository. For optional reporting, set `github.checks_file` to
   the separate Checks writer described in that guide. Only enable it
   when authorized to update GitHub checks. Never configure a personal
   `github.token_file` on the team account.
3. Register a GitHub App for [browser authorization](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app).
   Restrict installation to the intended repository, with Metadata, Pull
   requests and Contents read access. Keep user tokens expiring and grant
   no write permissions. Use the exact callback URL
   `https://review.example.com/callback`. This App may also serve as the
   inbox reader. Keep the Checks writer separate. Sign-in uses a browser
   state cookie and PKCE. GitHub authenticates each person and limits the
   App user token to their permissions.
4. Store the following two files under the team account. Replace all
   example IDs, names and paths. Keep credentials outside repositories,
   in a private directory (0700) with owner-only files (0400 or 0600).
   The GitHub App client ID is different from the numeric App ID.

The team account's regular `config.yaml` selects the repository, people and
trusted image.

```yaml
github:
  repository: 'acme/shop#123'
  reviewers: [45]
  preview_authors: [765]
  inbox_file: /var/lib/parcela/private/inbox.json
  review_image: /var/lib/parcela/private/review-v1
```

A separate `/var/lib/parcela/private/viewer.json` selects the HTTPS origin
and capacity. Keep `publish_links` false unless the private viewer address
can be disclosed in GitHub check details. Enabling it requires a Checks writer.

```json
{
  "host": "review.example.com",
  "client_id": "Iv1.example",
  "client_secret": "replace-with-private-client-secret",
  "capacity": 1,
  "publish_links": false
}
```

Run this foreground command as the team account, with its own HOME and
configuration. It installs no system services and opens no TCP port.

```sh
parcela --state-dir /var/lib/parcela/state server reviews \
  --config /var/lib/parcela/private/viewer.json
```

The viewer listens at `/var/lib/parcela/state/reviews/viewer.sock` (0600).
Keep the parent directories private. Only the trusted TLS endpoint should
access it. For example an operator-controlled Caddy that already has permission
to reach that socket can use the following route behind a restricted tailnet
listener. Configure the listener binding, grants and certificate separately.
Never bind the route to all interfaces.

```caddyfile
{
    auto_https off
    servers {
        strict_sni_host on
    }
}
https://review.example.com:24445 {
    bind 127.0.0.1
    tls /path/to/chain.pem /path/to/key.pem
    reverse_proxy unix//var/lib/parcela/state/reviews/viewer.sock
}
```

This standalone example binds only loopback. Choose an unused local port
on that listener, for example `https://review.example.com:24445`, and use
the approval-controlled Tailscale Service's raw TCP 443 forward to that
port. Install and renew the matching certificate externally. If using an
existing shared Caddy instead, merge only the site-specific route into its
protected TLS listener. Never change global settings on unrelated sites.

Preserve the exact Host and Origin. The viewer rejects rewritten authorities
such as `localhost` even when a forwarding header carries the expected name.
A direct Serve-to-socket mapping is unverified. In disposable tests, Caddy
terminated TLS and forwarded to the viewer socket. Unauthenticated requests
to the private API and dashboard returned 401 and mismatched SNI and Host
returned 421. The test used loopback, without external DNS or a real Service.
Disable access logging of callback query strings, headers and cookies.
Use a dedicated origin with no other applications, scripts or service workers.
A plain HTTP forward to a personal dashboard is unsafe. No GitHub webhook or
inbound public listener is needed. Changes to viewer or GitHub settings stop
the foreground process. Restart it under the intended configuration.

### From PR to preview

1. Open the viewer and sign in with GitHub. A link contains the pinned
   repository slug and PR number. Visiting it cannot launch anything.
   Sessions last at most 15 minutes. User tokens stay in memory. There is
   no refresh-token storage. Each private request rechecks the repository ID,
   slug and current user permission. Forwarded identity headers grant nothing.
2. Choose **Request access** to ask for read-only frames. The request is
   tied to the signed-in browser and reviewed head. Only one request can wait
   per PR. Use **Withdraw request** to cancel. A reviewer can deny a pending
   request directly in the queue. Approval applies only to the requested browser,
   even if a replacement signs in with the same GitHub account.
3. An allowed reviewer with Maintain or Admin access must have approved the
   exact head on GitHub. The author must be separately allowed and distinct
   from that reviewer. Only non-draft, same-repository changes to the default
   branch qualify. Choose **Inspect approval**, compare the base, head,
   source and image hashes, then **Launch offline VM** within 60 seconds.
   This second action consumes the ticket. A poll, label or PR comment never
   grants execution.
4. Each room reserves a slot during preparation, confirmation and execution.
   Capacity is one or two rooms. A VM uses two virtual CPUs and 4 GiB RAM
   plus host overhead. Each run has its own network-free guest, browser
   and app. Only the initiating browser can send numbered inputs. Use
   **Access requests** to approve an observer after verifying their numeric
   GitHub ID. They can retrieve the latest frame, without controlling the
   guest. **Deny request** rejects only the pending browser. **Remove observer**
   revokes the current grant and leaves a pending request in place. Remove the
   current observer before admitting another browser.
5. Choose **Stop VM** or sign out. The VM expires after five minutes or 60
   seconds idle. Approval is checked before frames and periodically while
   waiting. A new revision, changed base, dismissed approval or failed
   authorization ends access on detection. Already viewed pixels cannot
   be recalled. Never enter secrets into a guest.

The queue, login cookies' server-side records and guests do not survive a
restart. The VM monitor bounds lifetime independently of GitHub. Optional
checks are best effort. The service journals acknowledged check IDs under
`reviews/checks` and closes interrupted checks on the original installation
before accepting connections. A missing or changed Checks installation stops
recovery. Restore the original configuration. If GitHub accepted a create
request but its response was lost before journaling, reconcile that check
manually. Do not use preview availability as a merge gate.

### Verification

`scripts/check` uses synthetic GitHub responses for admission, control and
check recovery. With a trusted offline image, `scripts/check-review-capture`
also exercises the team viewer against a real offline guest. It tests the
first frame, reviewer input, a read-only observer, and teardown when
approval is withdrawn. The test injects authenticated sessions. Verify
the browser login, callback, actual App permissions, two-device policy and
certificate renewal separately before admitting users.

### Acceptance checks before deployment

- Opening a PR or visiting its link never starts code. Duplicate events
  cannot create duplicate VMs. A dismissed or stale approval fails closed.
- An allowed network peer without repository access cannot see frames,
  send input or infer a private PR's status. Client-supplied identity
  headers confer no authority.
- Two PRs can use the same guest port. Stopping one closes its active streams
  and leaves the other running. An old link never resumes a replacement VM.
- Neither developer needs an active session. Restarting either personal
  proxy leaves reviews available. A service restart reaps expired guests.
- A shared service account separates routine ownership. Tower administrators
  can still control the host. Use a separate runner for stronger isolation.

See [sandbox placement and capacity](sandbox-design.md) and the
[isolated browser experiments](route.md) for the underlying constraints.
