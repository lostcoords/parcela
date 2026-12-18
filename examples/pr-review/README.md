# Reviewing a pull request opened by an agent

An agent opens PR #42. A reviewer wants to try the change without handing the branch a terminal on their laptop. The first step is to identify the exact change. The [offline exercise](#inspect-a-captured-request) checks identity without starting services. The [dashboard capture](#build-a-private-review-image) can run an approved revision in an offline VM.

See the [sandbox design and compatibility review](sandbox-design.md) for worktree placement, agent handoff, URL routing and Tower capacity estimates.

See [who owns a preview](team-previews.md) for personal sharing, browser approval and the experimental team review service.

## What the offline checks cover

The checks use trusted synthetic inputs. The dashboard can list PRs with a GitHub App or a reviewer token. Only the reviewer flow can request a preview. There is no path from that inbox to these test runners.

| Question | Evidence | Remaining limit |
| --- | --- | --- |
| Can a single VM run several worktrees? | [Capacity measurements](capacity.md) compare a shared guest with separate guests and measure concurrent SQLite writes during JS and CSS rebuilds. | The database uses RAM storage. Test the intended stack before sizing a pool. |
| Can two reviewers reach the right VM on identical ports? | [Guest route](route.md) checks separate channels, scoped grants and active stream revocation. | Synthetic identities and fixed text. The [connected Chromium check](route.md#connect-chromium-to-real-guests) exercises both guests and revokes one channel. |
| Can an agent continue after the VM is gone? | [Cold handoff](handoff.md) restores the working tree, untracked files, test output and data in a fresh guest. | A cooperative controller owns the temporary disks. No hosted agent or durable reaper. |


## List pull requests on Linux

The [App inbox](../../docs/app/views/pages/worktrees.html.md#list-pull-requests-with-a-github-app)
needs only **Pull requests** read and automatic Metadata read. Use the same JSON
format as the checks example below. An installation with both permissions can
use one file for both settings. Each operation requests a separate token for
one repository and just the permission it uses.

```sh
parcela config set github.repository 'owner/repo#123'
parcela config set github.inbox_file "$HOME/.config/parcela/checks/checks.json"
parcela server inbox
```

The command reads up to 20 open PRs once. It never starts a guest or writes
a check. Dashboard refresh uses the App when no reviewer token is configured.
Keep the private key outside projects. A private key can issue new tokens for
any installation of that App.

## Report preview status on GitHub

An optional GitHub App publishes a **Parcela preview** check on the reviewed commit.
This tells collaborators when a private review starts and ends. It never links to
the dashboard, attaches a screenshot, posts comments or accepts remote commands.

1. [Register a private GitHub App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/registering-a-github-app).
   Disable webhooks. Grant just **Checks** read and write plus automatic Metadata read.
   Leave the callback URL empty. Install only on the selected repository.
2. On the Linux review host, keep the App's unencrypted RSA private key and a
   separate JSON file outside all checkouts. Use mode 0700 for the directory
   and 0600 or 0400 for each file. Keep the reviewer token read-only.
   Anyone with the App key can act as the App on its installations.
3. Copy the App ID from the App settings and the installation ID from its
   installation URL. Match the account's `github.repository` exactly. An example
   `checks.json` looks like this.

```json
{
  "repository": "owner/repo#123",
  "app_id": 45,
  "installation_id": 67,
  "key_file": "/home/alice/.config/parcela/checks/app.pem"
}
```

4. Enable reporting with `parcela config set github.checks_file "$HOME/.config/parcela/checks/checks.json"`.
   The host uses `/usr/bin/python3` and `/usr/bin/openssl`. Keep the separate
   [dashboard review configuration](../../docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview)
   in place. Listing PRs, inspecting a preview and approving on GitHub never publish a check.

After explicit launch confirmation and final admission, a background worker
creates a [check run](https://docs.github.com/en/rest/checks/runs#create-a-check-run).
It updates the same check when an interactive frame is available and when the
session ends. A captured screenshot or a normally ended session concludes
**neutral**. A failed preview reports **failure**. The worker requests an
[installation token](https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app)
limited to the pinned repository and Checks write permission for each update.
It attempts immediate token revocation after each request.

Delivery is best effort. One reporter handles updates in order. A second launch
can wait in the queue while the previous check finishes. The guest never waits
for reporting. If the queue fills, Parcela skips the extra report and logs a
warning. Network failures or an abrupt proxy exit can leave a check missing
or stale. Keep this informational check out of required merge gates. A green
build still needs its own tests.

Use `parcela config unset github.checks_file` to disable reporting for future
launches. To revoke the App's access immediately, uninstall it in GitHub.

## Build a private review image

The dashboard offers experimental, opt-in **screenshots and interactive previews** on Arch Linux x86-64. Normal inbox refresh is metadata only. No webhook, comment or PR event can start a guest. See the [account setup](../../docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview). Use an isolated review machine with an up-to-date kernel, microcode, Chromium and QEMU. Running untrusted code can expose bugs in the hypervisor or kernel.

Use a trusted checkout and the build tools listed under [Exercise a disposable preview](#exercise-a-disposable-preview), plus Bubblewrap, Arch Chromium, Liberation fonts (optionally Noto Sans Symbols 2 for additional glyphs) and signed Python and lsof packages matching the signed bootstrap. Keep the detached package signatures beside the downloads. Check the origin of the bootstrap and packages independently. The build uses the local kernel, Caddy, Chromium libraries, fonts and a locally compiled Parcela. It requires KVM access and unprivileged user namespaces. Run as your ordinary account.

```sh
install -d -m700 "$HOME/.local/share/parcela"
image="$HOME/.local/share/parcela/review-v1"
scripts/build-review-image "$image" \
  /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/lsof-VERSION-x86_64.pkg.tar.zst \
  /path/to/python-VERSION-x86_64.pkg.tar.zst
scripts/check-review-capture "$image"
```

Save both SHA-256 digests separately and compare them at confirmation.
Choose a new directory for each build. Rebuild and switch the configured path
when the kernel, browser, service runtime or Parcela changes. Always build from
a trusted checkout.

The capture check uses a synthetic repository and an ephemeral RSA key. It
requires Python 3 and OpenSSL on the host. It boots real guests, kills a
launcher during boot, checks pixels after a click and typed input, and tests
an explicit stop. It rejects another session and replayed actions. A simulated
dismissal or loss of reviewer access blocks the next frame.

An offline GitHub API fixture verifies that each confirmed launch creates
one check, updates it in place and revokes the installation token after each
update. The test makes no GitHub requests and runs no incoming PR.

The first image is intentionally small in scope. The repository must start its HTTP app offline via a root `parcela.yaml` and the assigned port. There is no Git checkout or history. For example, a self-contained static project can use:

```yaml
version: 1
project: review
services:
  web:
    http: {healthcheck: /}
    command: caddy file-server --root . --listen 127.0.0.1:$PORT
```

One VM uses 2 vCPUs, 4 GiB guest RAM and a 256 MiB temporary home shared across the two guest users. Budget extra memory for the host, emulation and boot image copies. The emulator has an 8 GiB address-space ceiling. This is not a host-wide memory reservation. The app runs as a separate user from Chromium. Neither has a network interface beyond loopback. No persistent disk, browser debugging port, HTTP gateway or preview URL exists. The only guest output delivered to the dashboard is 960 × 600 RGBA frames. Rebuild older images for interactive review. The guest uses an internal Chromium pipe and accepts only bounded five-byte input commands on a private virtio channel. The independent Python deadline includes suspend time. Each action triggers fresh GitHub reads. Expect API latency, and never type sensitive data.

The proxy verifies the [review history](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request) and [Git tree](https://docs.github.com/en/rest/git/trees#get-a-tree). Source transfer allows 1,024 entries, 512 files, 16 MiB total, 2 MiB per file, 64 source requests and 32 raw blob reads. Unsupported inputs fail closed. Revocation during capture prevents release on recheck. Interactive sessions check approval before releasing every new frame and stop on failure. Dismissal while idle is detected on the next check. The host deadline and parent-death signal bound its lifetime. See the [fixture cleanup checks](guardian.md) and the [suspend and reboot test](power.md) for the failure cases covered.

For the separate opt-in GitHub contract test, see [Check GitHub review admission](github.md). It needs independent accounts and a short-lived, repository-scoped token.

## Inspect a captured request

From a trusted copy of Parcela, use the included synthetic GitHub response.

```sh
cd examples/pr-review
review=$(mktemp)
python3 -I inspect_pr.py --repo-id 123 --author-id 765 --number 42 --base main \
  < request.json > "$review"
cat "$review"
python3 -I inspect_pr.py --repo-id 123 --author-id 765 --number 42 --base main \
  --previous "$review" < request.json
rm "$review"
```

Try replacing the second input with a copy that changes the head or base commit. The comparison fails. The policy also rejects a fork, missing source repository, unexpected PR number or author, draft or closed request. The output contains only the reviewed identifiers and `execution: disabled`. Comment commands, labels, titles and branch names have no authority.

A real input would be a [GitHub pull request response](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request). Get the expected repository ID, base branch and allowed author IDs independently from the trusted repository owner. Do not copy them out of the request as policy. Anyone can forge a JSON file. This exercise checks consistency only. Its output can never authorize a run.

## Exercise a disposable preview

The Linux check builds its own two-commit repository and a synthetic PR. Run it from a trusted Parcela checkout. It accepts only the two signed Arch Linux inputs below, with their detached `.sig` files alongside them. It has no option to run a real PR or a supplied directory.

```sh
scripts/check-pr-vm /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/lsof-VERSION-x86_64.pkg.tar.zst
```

Use an unprivileged account on x86_64 Linux with KVM, a readable kernel (`KERNEL` overrides the default), QEMU, jj, Python 3.11 or later, Cargo, Caddy, GNU cpio, bsdtar, util-linux, GnuPG and the Arch keyring. See the [Linux guardian requirements and crash checks](guardian.md) for private staging and teardown. The check uses the same signed bootstrap as `scripts/check-relay-vm`. It neither installs packages nor changes host trust. Prepare the Cargo dependencies first for an offline run.

1. The test rejects an outdated head SHA. It dirties the source directory, exports two specific files from the pinned commit with jj and records their digests. The test script chooses the fixture. The metadata comparison never grants execution.
2. The trusted test driver simulates an explicit confirmation from a different reviewer. It binds the diff, guest image, kernel, launcher and resource policy to a 60-second single-use ticket. It reads the inputs again before redemption. Both a lost controller and a spent ticket require a new confirmation. This assumes private staging stays unchanged between verification and boot. Production needs verified reviewer access, a fresh GitHub response and an immutable launch image.
3. A guest boots without a network adapter, persistent disks or host mounts. QEMU supplies one vCPU and 3 GiB of RAM. Inside the guest, a fresh user has a 64 MiB temporary home and a 128-task limit. The check verifies the file digests and rejects an allocation larger than the home.
4. Parcela starts the synthetic app with sharing and widget injection disabled. A guest-local HTTPS request verifies the certificate and confirms that the reviewed page is served. The host terminates the still-running VM 20 seconds after launch and removes its staging directory.

This is a regression test for the guest lifecycle. It provides no authenticated reviewer session, hostile-code containment guarantee, remote checkout, browser gateway or recovery after a host crash. The test deliberately uses only trusted fixture code.

## Proposed interactive reviewer experience

1. **Inbox.** The signed-in local dashboard lists open requests for explicitly connected repositories. Show the repository, PR number, author, base, short commit IDs and a link to the diff. An agent may request review but cannot approve its own run. Keep the inbox out of injected widgets and shared domains.
2. **Review.** A designated maintainer selects a commit. Show changes to startup commands, hooks, dependencies and data requirements, alongside the proposed VM image, network rules, resource budget and expiry. Warn on changes to those inputs. Reject forks initially. Treat same-repository code as untrusted too.
3. **Start isolated preview.** Require a fresh confirmation from the authorized reviewer. Verify access and resolve both commits again before starting. Reject any change and show the new diff. If isolation is unavailable, stop here.
4. **Open and discard.** Give that reviewer a private URL for this generation. Show the running commit and remaining time. A push marks the old preview stale and revokes its route. Starting a new version requires another review. Close, expiry, revoked access and explicit discard remove the route and destroy the guest, data and credentials.

```mermaid
sequenceDiagram
    participant A as Agent
    participant G as GitHub
    participant P as Trusted Parcela process
    participant R as Reviewer
    participant V as Disposable VM
    A->>G: Open PR
    P->>G: Read metadata for configured repository
    P->>R: Show change and isolated run plan
    R->>P: Confirm this commit and policy
    P->>G: Recheck reviewer access and both commits
    alt Identity or policy changed
        P-->>R: Review again
    else Approved and unchanged
        P->>V: Supply pinned source and synthetic data
        V-->>P: Report ready on allowed app port
        P-->>R: Issue reviewer-only preview URL
        P->>V: Destroy on close, change or expiry
    end
```

## Enforcement before running any PR

**Keep GitHub access on the trusted side.** Start with explicit refresh and a [GitHub App token scoped to one repository](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app). Read pull requests only for discovery. Handle source acquisition separately. If webhooks are added, [validate the raw payload signature](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries), deduplicate delivery IDs and re-read authoritative state. Never start a job from a webhook, label or comment alone. Follow [GitHub's guidance on privileged workflows](https://docs.github.com/en/actions/reference/security/secure-use).

**Keep approval outside the checkout.** Pin the installation, repository and source IDs, PR, author, base ref and SHA, head SHA, reviewer, approved recipe, VM image digest, limits, network policy and expiry in a single-use server record. Require the local dashboard session plus a verified reviewer identity and current repository permission. The author allowlist only filters requests. Never accept policy from the PR. Fail closed on stale, unavailable or conflicting data.

**Put the worktree inside a disposable guest.** [Linked Git worktrees share repository state](https://git-scm.com/docs/git-worktree). A normal Parcela environment also runs commands as its owner and can inherit that owner's environment. Running `parcela create --up` or adding `--no-share` on the host cannot isolate hostile code. Fetch the exact commit through a trusted broker and transfer source without host Git metadata. Materialize files and run all checkout, dependency, hook and build steps in the guest. Do not mount the host home, SSH agent, Docker socket, registry, real database, snapshots, caches or credentials. Use disposable fixtures and an isolated database per preview.

**Constrain both network and browser.** Deny guest egress by default, including the host, LAN, tailnet and metadata services. Only allow dependencies through an explicit proxy when required. Enforce CPU, RAM, disk, process and lifetime limits outside the guest. Bind a reviewer-only gateway to one app port and a unique origin on a separate site from trusted apps. Use an isolated browser profile with restricted network access. Never inject the dashboard widget, forward control credentials or reuse cookies. Do not inherit the user's Tower sharing defaults.

**Prove cleanup.** Test hostile hooks and HTML, denied host and network access, spoofed requests, force pushes during approval, duplicate deliveries, exhausted budgets, expired sessions and controller crashes. Reconcile orphaned guests and routes on startup. Keep a minimal audit of who approved which commit, when it stopped and why. Retain no application secrets or raw GitHub payloads.
