# Who owns a preview on a shared machine?

Alice and Bob can both run a project named `shop`. Alice can also let Bob review
her running app. Bob visiting her link does not give him Alice's shell, create
a second checkout or transfer ownership of the environment.

A GitHub review belongs to the team. The proposed design gives that work to
a [dedicated Linux account](../team-server) called `parcela`. All three accounts use
one installed Parcela executable. **Team review hosting is a proposal.**
Version 0.12 supports [manual dashboard review](README.md#build-a-private-review-image)
under the dashboard owner's OS account.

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
Background polling, a persistent queue and remote reviewer sign-in remain
future work.

## Proposed team review service

Give the team viewer its own Tailscale Service when its audience differs
from the developers sharing personal apps. The [sharing proposal](../../specs/sharing.md)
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
`https://review.example.com/shop/pull/42`. The route resolves to an
immutable repository ID and PR number. The page shows the reviewed SHA and
opens a session bound to the exact run. Guest scripts never execute on this
origin. The app and browser stay together inside the VM. A link carries no
credential. A new commit invalidates the old session, even at the same URL.

| Principal | Allowed actions |
| --- | --- |
| Contributor or agent | Open a PR, request review, read the GitHub check |
| Authenticated team member with repository access | View the check and request a session for an approved revision |
| Authorized reviewer | Approve an exact revision, confirm a launch, grant an interactive session, stop a preview |
| Review service | Verify policy, fetch pinned inputs, enforce quotas, start and destroy guests, update the check |
| Guest | Serve the approved app to its isolated browser with no host mounts, credentials or external network |

### From PR to preview

1. Poll a repository allowlist with a narrowly scoped GitHub App. This
   works behind the tailnet without exposing an inbound webhook. Deduplicate
   events by installation, repository, PR and head SHA. A request only queues work.
2. Authenticate the reviewer through the trusted viewer. Verify repository
   access and an independent maintainer's approval of this exact commit.
   Require a separate launch confirmation showing the base, head and image.
   Repeat these checks when admitting the job. A PR comment, label or URL
   cannot authorize execution.
3. Use a non-login account with its own private state, no sudo, no Docker
   socket and no access to developers' home directories. Keep the signing key
   outside the guest. Enforce limits before starting one disposable VM per
   approved revision. Never fall back to a host worktree.
4. Give each viewer an expiring, revocable session. Limit interactive control
   to one reviewer at a time. A second reviewer may observe with permission.
   Keep the launcher and its control socket unreachable from the guest.
5. Revoke sessions and destroy the guest on a new commit, withdrawn approval,
   PR closure or expiry. Reconcile unfinished jobs after a crash before
   reopening access. Report the outcome on the original GitHub commit.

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
