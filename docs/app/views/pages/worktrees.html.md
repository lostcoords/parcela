# Worktrees and agents

To run coding agents in parallel, give each one a checkout. Run the same `parcela.yaml` in each one.

## Names and isolation

| Checkout of `shop` | Default URL |
| --- | --- |
| Main checkout | `https://shop.localhost:1443` |
| jj workspace or Git worktree `signup` | `https://signup-shop.localhost:1443` |
| HTTP service with `subdomain: api` in `signup` | `https://api-signup-shop.localhost:1443` |

Parcela remembers identity on first registration. Renaming a branch keeps the same URL. If two inferred preview names collide, Parcela reserves the next available name, such as `review-2`. Explicit names and the primary URL stay fixed. An explicit conflict stops startup. Use `--name review` on first start to choose a name, or `--primary` for the main URL after the old holder releases it with `rm`. Long derived names are shortened to fit DNS limits and get a hash suffix.

Each environment has its own processes, ports, logs, and runtime directory. Processes still run as your user. Separate databases and queues in [your app configuration](/docs/frameworks#separate-data).

## Run several agents at once

For a Git project, give each agent a branch and a short environment name. Review the setup hooks and data configuration on the selected revision first.

```sh
parcela create signup --new-branch feature/signup --up --no-share
parcela create billing --new-branch feature/billing --up --no-share
parcela status
```

`signup` determines the preview URL. The branch can have a longer name, including slashes. Each command starts the services in the background and waits for readiness. Leave off `--up --no-share` to review the checkout before running anything. To share a preview, [check the settings](/docs/cli#sharing) with `parcela sharing --name signup`. Replace `--no-share` with an explicit sharing flag, for example `--domain dev.example.com` on a [configured host](/docs/shared-machines#route-a-shared-domain).

| Goal | Command |
| --- | --- |
| Attach a free local branch | `parcela create review --branch feature/review` |
| Branch from a particular commit | `parcela create fix --new-branch fix/login --revision main` |
| Try a revision with detached HEAD | `parcela create demo --revision HEAD~1` |
| Create a jj workspace at `@` | `parcela create demo` in a jj repository |

Git starts from the committed revision. Uncommitted edits stay in the source checkout. Parcela chooses jj when present, including colocated repositories. jj follows its usual snapshot rules. Choose a different location with `--directory DIR`.

To create a worktree from an app, run `parcela ui` and open its private dashboard link. In the app’s local debug menu, approve access for a trusted project and choose **New worktree**. You can also choose **New worktree** directly on a registered Git row in the dashboard.

Enter a worktree name. For Git, keep **Detached HEAD**, choose **New branch** to start at the current commit, or enter a free **Existing local branch**. The branch name can contain slashes, as in `feature/signup`. Select **Review**. Check the source, destination, branch and revision before choosing **Create worktree**. Only the dashboard can confirm creation. The new environment stays stopped until you start it. Use the CLI to select a directory, custom revision or snapshot.

Use `--json` and keep the returned `.workspace.id` and `.workspace.source` for each agent. From any directory, use `parcela --workspace "$ENVIRONMENT_ID" status`, `logs`, `task`, `restart`, or `down`. Names and URLs also work as selectors when unambiguous.

If you already use `git worktree add` or `jj workspace add`, keep that workflow. Run `parcela up --detach` inside each existing checkout. Parcela assigns a free backend port to each service, so both copies can run at once.

### Start a worktree from a bookmark

You can stop a local worktree overnight and open the same page tomorrow. `parcela down` stops its processes and keeps its registered name. Leave the account proxy running. If you stopped the proxy too, run `parcela server start` first.

1. Open the saved local URL, such as `https://signup-shop.localhost:1443/orders/42`. The proxy shows a waiting page. Visiting the link runs no project commands.
2. Choose **Open in dashboard**. If you need to sign in, run `parcela ui` and open its private link in the same browser profile. Return to the waiting page and open the dashboard again.
3. Check the worktree and click **Start**. The original tab reloads the saved URL when the service is ready. If startup fails, check **Logs**.

An app that already has permission to manage its project can also show **Start** directly. Starting from the dashboard keeps those permissions with the dashboard. In either case, starting a worktree runs its configured commands as your OS user and applies your [account sharing defaults](#preview-sharing).

This works on the machine running the proxy. For a saved domain, use the [shared bookmark flow](/docs/shared-machines#reopen-a-stopped-shared-bookmark) from the account that runs the app. A LAN address or tailnet URL stops working when you stop the environment. A visitor cannot use that address to run your code. To release a local name permanently, [remove its registration](#clean-up).

### Reproduce a test dataset

First bind the app's databases and uploads to `PARCELA_DATA_DIR` and declare [snapshot data](/docs/configuration#data). Configure a `tasks.seed` command if the project needs synthetic fixtures. Review its effects before running it.

```sh
parcela create baseline
parcela -w baseline up --detach
parcela -w baseline task seed
parcela -w baseline down
parcela -w baseline snapshot migration-fixture
parcela create migration-trial --from migration-fixture --up --no-share
parcela -w migration-trial task test
parcela -w migration-trial down
```

The new checkout gets independent data, processes, ports, and URLs. Snapshotting requires a stopped environment. Restore fills only a new data directory and never overwrites an existing one. It restores data, not source: choose `--revision` when reproducing an exact code revision. Setup still runs on first start, so make its commands safe for restored data.

See the environments registered to your user and sibling checkouts in this project.

```sh
parcela status
```

For Git, look for the branch and short commit in the **Git** column. The local dashboard and approved app menu show the same details. Filter by branch or commit to find an agent's worktree. If the app lives in a subdirectory such as `apps/web`, Parcela looks for the same path in sibling checkouts.

After publishing a branch, choose **Compare on GitHub** on its signed-in dashboard row to review a pull request against the default branch. Parcela checks that the local tracking ref for that branch on `origin` matches the checkout's commit. It accepts one github.com SSH or HTTPS origin without embedded credentials. Detached checkouts and jj workspaces have no comparison action.

This opens GitHub in your browser. Parcela never fetches, pushes or submits a pull request. The tracking ref may be stale, so check the repository, commits and base branch on GitHub before submitting.

### Reviewing an agent’s pull request

Read the diff before running a branch. A linked worktree shares repository state and runs hooks and services with your OS permissions. `--no-share` only controls network publishing. If you trust the revision, [start a local worktree](#run-several-agents-at-once) and optionally [limit its lifetime](/docs/cli#time-limits-for-previews). For other revisions, use an isolated VM without host mounts or personal credentials.

Parcela can list the 20 most recently updated open PRs in one repository. Choose credentials for the tasks you need.

| Goal | Credential | Repository permission |
| --- | --- | --- |
| [List PRs on Linux](#list-pull-requests-with-a-github-app) | GitHub App | Pull requests read |
| [List PRs as a reviewer](#connect-a-reviewer) | Fine-grained reviewer token | Pull requests read |
| [Inspect and launch a VM](#capture-an-offline-pr-preview) | Reviewer token and explicit confirmation | Pull requests and Contents read |
| [Publish a preview check](#report-preview-status-on-github) | GitHub App | Checks read and write |

Keep the required Metadata read permission. Pin the repository using its numeric ID, available from `gh api repos/OWNER/REPO --jq .id`. Store keys, tokens and JSON files outside all checkouts in a private directory you own (mode `0700`). Use regular files with mode `0600` or `0400`. Other programs running as your OS user can still read them.

### List pull requests with a GitHub App

[Register a private App](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app) and install it only on the selected repository. Disable webhooks. Grant **Pull requests** read access. Save the App’s unencrypted RSA key in the private directory. Anyone with the key can act as the App on its installations. On the Linux host, create `$HOME/.config/parcela/checks/checks.json` with your App ID, installation ID, exact repository and absolute key path.

```json
{
  "repository": "owner/repo#123",
  "app_id": 45,
  "installation_id": 67,
  "key_file": "/home/alice/.config/parcela/checks/app.pem"
}
```

```sh
parcela config set github.repository 'owner/repo#123'
parcela config set github.inbox_file "$HOME/.config/parcela/checks/checks.json"
parcela server inbox
```

`parcela server inbox` uses the App, fetches once and exits. It does not poll, approve a revision, start code or publish a check. Run `parcela config unset github.inbox_file` to disable this connection.

### Connect a reviewer

Install GitHub CLI. The reviewer needs Maintain or Admin access. Get their numeric ID with `gh api user --jq .id` while signed in as that reviewer.

Create a [fine-grained personal access token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) for that repository only. Grant **Pull requests** read access. For VM previews, also grant **Contents** read access. Choose a short expiration and check the actual grants on GitHub. Save just the token on one line. Keep it out of shell history, project environments and YAML.

```sh
parcela config set github.repository 'owner/repo#123'
parcela config set github.reviewers '45'
parcela config set github.token_file "$HOME/.config/parcela/inbox/github.token"
parcela ui
```

Choose **Pull requests** then **Refresh**. When `github.token_file` is set the dashboard uses the reviewer token through a dedicated [GitHub CLI invocation](https://cli.github.com/manual/gh_help_environment) with an empty profile. A failed token check stops the refresh. Without that setting, the dashboard uses the configured App. The list clears after five minutes. Keep the dashboard private because all signed-in sessions can use the configured credentials.

To disconnect the reviewer, run `parcela config unset github.token_file` and revoke the token on GitHub. If an App inbox is configured it remains available.

### Capture an offline PR preview

Both experimental modes run **one disposable VM** per preview. The configured reviewer must approve the exact commit on GitHub, then someone must inspect and confirm it in the private dashboard. Anyone who controls a signed-in local dashboard session can use the configured reviewer's existing approvals. Keep that session private.

This currently targets Arch Linux x86-64 with KVM, Bubblewrap, Python 3.11+ and QEMU. Use the [trusted image build and smoke test](https://github.com/lostcoords/parcela/blob/main/examples/pr-review/README.md#build-a-private-review-image) before enabling it. [Connect a reviewer](#connect-a-reviewer) with **Contents** read access so Parcela can verify the source. Get the author's numeric ID with `gh api users/LOGIN --jq .id`.

```sh
parcela config set github.preview_authors 765
parcela config set github.review_image "$HOME/.local/share/parcela/review-v1"
```

1. Open **Pull requests** and refresh. Choose **Inspect preview** for a non-draft PR in the pinned repository targeting its default branch. Forks, self-approvals and PRs with 100 or more reviews are ineligible.
2. Compare the commit, base, reviewer and image hashes with what you reviewed. Choose a mode within 60 seconds. A push, base change or dismissed approval invalidates the ticket.
3. Choose **Capture in VM** for a screenshot. The VM stops before the image appears. Choose **Start interactive VM** to keep the browser running inside the guest while you test a change.

In an interactive preview, click the image to focus the guest. Scroll, type printable ASCII or use Tab, Enter and Backspace. Escape releases focus. **Refresh frame** shows the latest pixels. **Reload page** reloads the app. The dashboard waits for the guest and checks GitHub before showing each new frame, so input may feel slower than a local browser.

**Never type secrets.** The PR controls every pixel inside the image. Use **Stop VM** when you're done. The VM stops after 60 seconds without input or five minutes total. A closed tab also attempts to stop the session. To run again, inspect again. To disable both modes, run `parcela config unset github.review_image`.

The app needs a root `parcela.yaml` that starts an HTTP service offline on the assigned port. Dependencies must already be in the image or source. There is no package download, host checkout, Docker socket, secret injection, host clipboard access or share URL. See [how capture works](/docs/architecture#offline-pull-request-capture).

### Report preview status on GitHub

To show teammates when a private preview starts and ends, [configure a GitHub App](https://github.com/lostcoords/parcela/blob/main/examples/pr-review/README.md#report-preview-status-on-github) for one repository. Give it **Checks** read and write access and keep the reviewer token read-only. If the same App reads the inbox, the two settings can point to the same JSON file. Each requires its own opt-in. Enable reporting on the review host with `parcela config set github.checks_file "$HOME/.config/parcela/checks/checks.json"`.

After you confirm a launch and Parcela verifies the approval again, the App creates a **Parcela preview** check on that commit. It updates the check in place without posting a PR comment. The check contains no private links or screenshots. Normal completion is neutral. Reporting can fail independently of the VM, so keep this check optional. To stop reporting future launches, run `parcela config unset github.checks_file`.

## Clean up

Stop the environment, then check what Parcela would remove.

```sh
parcela -w billing down
parcela -w billing rm --dry-run
```

Check the Git counts for changed and untracked paths. Commits ahead of the local upstream ref may still need pushing. Parcela never fetches, so that ref can be stale. If the [review](/docs/cli#rm) says unknown, inspect the checkout yourself before removing it.

Review the retained paths, teardown hook and Compose cleanup. If the plan looks right, run `parcela -w billing rm`. That releases the environment's name. The Git worktree and branch remain. Inspect your Git changes before removing the checkout. For the default path in the example, use `git worktree remove ../shop-billing` from the repository root. With jj, use `jj workspace forget billing` before removing its directory yourself.

If you already removed the checkout, the old registration can appear as missing. Inspect `parcela rm --prune --dry-run` before using `parcela rm --prune`. Pruning applies to **all** missing stopped checkouts in this account. If you moved the checkout, [reconnect it](#move-a-worktree) before pruning.

To stop all environments of this project, use `parcela down --all`. To stop all projects, use `parcela down --all-projects`.

`down` keeps everything on disk. `rm` forgets a stopped environment and frees its URLs. It keeps the runtime directory unless you add `--data`, but a configured teardown hook runs first and can delete external data. `parcela rm --orphans` lists the directories kept this way, and `parcela doctor` notes them.

## Move a worktree

Stop the preview before moving it. Run `parcela register` in the original checkout once if it was registered with an older CLI. From the main Git checkout, move the directory with Git and reconnect it by name.

```sh
parcela -w billing down
git worktree move ../shop-billing ../payments
parcela --path ../payments register --reconnect billing
parcela -w billing status
```

The preview keeps its environment ID, URLs and data. Reconnecting runs no hooks and leaves the environment stopped. Check any absolute paths your project stored before restarting.

Parcela checks the directory's inode and creation time. It refuses a different checkout even if its path and project name match. Copies, cross-filesystem moves and filesystems without creation times cannot reconnect. If you need to copy the checkout, plan a [snapshot and restore](/docs/cli#snapshot) before moving. Back up external databases separately.

## Set up a coding agent

Parcela ships instructions for coding agents inside the binary. Print them with:

```sh
parcela --skill
```

Use the same operating instructions with Claude Code, Codex, Cursor, or another coding agent. The output is Markdown. It tells the agent how to pick the right checkout, start it with `--detach`, read `--json` output, find URLs and logs and stop only its own environment. You can also [read the operating skill](/docs/operating-skill) here or [download it](/assets/parcela-skill.txt).

### Install the skill for Claude Code

[Claude Code discovers skills](https://code.claude.com/docs/en/skills) in `.claude/skills/<name>/SKILL.md`. Run this from the project root:

```sh
(
	set -eu
	skill_root=.claude
	skill_dir="$skill_root/skills/parcela"
	for skill_path in "$skill_root" "$skill_root/skills" "$skill_dir"; do
		if test -L "$skill_path"; then
			printf 'Refusing symlinked skill directory: %s\n' "$skill_path" >&2
			exit 1
		fi
	done
	mkdir -p "$skill_dir"
	stage=$(mktemp -d "$skill_dir/.install.XXXXXX")
	trap 'rm -f "$stage/SKILL.md"; rmdir "$stage"' EXIT
	parcela --skill > "$stage/SKILL.md"
	test -s "$stage/SKILL.md"
	ln "$stage/SKILL.md" "$skill_dir/"
)
```

It writes `.claude/skills/parcela/SKILL.md` and refuses to replace an existing one. To install it for every project, replace the `skill_root=.claude` line with `skill_root="$HOME/.claude"`. After upgrading Parcela, compare `parcela --skill` with the installed copy and update it.

Then ask Claude Code something bounded:

```text
/parcela Show this checkout's status and URLs. Don't start or stop anything.
```

### Configure a project with an agent

Run `parcela init --prompt` or [copy the setup prompt](/docs/getting-started#install-it-with-your-agent). Paste it into your agent in the project root. Review the dependency plan before starting a second checkout.

## Share with another device

Sharing is off by default and lasts for one run. A plain restart keeps the live sharing choices. [Host defaults](/docs/cli#config) apply to new primary runs. To include previews too, run `parcela config set sharing.previews true`. Explicit flags or sharing environment variables also work for a single preview.

### Preview sharing

Before starting a checkout, run [parcela sharing](/docs/cli#sharing) with the flags you plan to use. It shows which settings come from the shell, your account or the command line. These examples leave existing runs untouched.

```sh
parcela sharing
PARCELA_DOMAIN=team.example.com parcela sharing --domain preview.example.com
parcela sharing --no-share
```

The second command selects only `preview.example.com` for domain sharing. It skips saved LAN and Tailscale defaults. The third shows a local-only run. To start it that way, use `parcela up --detach --no-share`. For an already shared environment, use `parcela restart --detach --no-share`.

### Share on the same network

```text
$ parcela up --detach --lan
✓ hello is running at https://hello.localhost:1443
            https://hello.local:1443
  api       https://api-hello.localhost:1443
            https://api-hello.local:1443
```

Each service also answers at a `.local` name, which the device on your network resolves over mDNS. Parcela publishes the names with `dns-sd` on macOS or `avahi-publish` on Linux, and Caddy listens on this machine's LAN address with the same port. Devices on the network reach only the environments started with `--lan`, and only once you approve them. The first time a phone opens a `.local` name it shows a page that waits for approval; approve it on the dashboard at `parcela-dashboard.localhost` or with `parcela devices approve ID`, and the page opens the app. See [`devices`](/docs/cli#devices).

The device does not trust Parcela's certificate authority, so it warns first. To install the certificate, tap "Download the certificate" on the waiting page and follow "How to install it", or open `/_parcela/certificate` on any `.local` name. Whether that stops the warning on a phone is not verified yet: on an iPhone with the root installed, Brave still showed the page as not trusted. Compare the fingerprint it shows with `parcela trust --fingerprint` before you trust it, and read [what that allows](/docs/faq#what-does-trusting-the-certificate-authority-allow). If the network changes, run `parcela restart --lan`. `--lan-ip IP` picks the address when the detected one is wrong, for example behind a VPN, and turns on `--lan` by itself. `--lan` needs `dns-sd` or `avahi-publish` on `PATH` and refuses a public address, so a machine with one, such as a cloud VM, cannot serve its app to the internet this way. To drop the `:1443` from `.local` URLs, run `parcela relay install --lan` once, then restart the environment; see [`relay`](/docs/cli#relay). `PARCELA_LAN=1` in the environment works like `--lan`, and `PARCELA_TAILSCALE=1` like `--tailscale`. To share every primary checkout in your account, for example a remote dev box you reach over the tailnet, run `parcela config set sharing.tailscale true` or `sharing.lan true`.

### Share on your tailnet

```text
$ parcela up --detach --tailscale
✓ hello is running at https://hello.localhost:1443
            https://mb.tail1234.ts.net
  api       https://api-hello.localhost:1443
            https://mb.tail1234.ts.net:8443
```

Each service gets its own HTTPS port on the selected node through `tailscale serve`. Use a client that supports Unix socket targets. Check your tailnet policy to see who can reach that node. You can [choose a dedicated daemon](/docs/shared-machines#use-a-dedicated-tailscale-node). It never uses Funnel. It needs the Tailscale CLI, a connected machine, MagicDNS and HTTPS certificates turned on for the tailnet. Parcela picks ports that `tailscale serve status` shows free, and leaves the rest of your serve configuration alone.

### Share under your own domain

```text
$ parcela up --detach --domain dev.example.com
✓ hello is running at https://hello.localhost:1443
            https://hello.dev.example.com
  api       https://api-hello.localhost:1443
            https://api-hello.dev.example.com
```

If two accounts use the same machine, [assign each a wildcard domain and port](/docs/shared-machines#route-a-shared-domain). For example, Alice's preview API could be `api-review-hello.alice.example.com`.

Point `*.dev.example.com` at the address of your front proxy. Each new environment gets a single label under this wildcard. Your proxy handles TLS and access policy. Parcela serves plain HTTP on loopback port 1480 by default. Use `--domain-port N` to change it.

Here’s a front Caddy configuration for a tailnet address with a DNS provider module. Substitute your own address, zone and provider.

```text
*.dev.example.com {
    bind 100.101.102.103
    tls {
        dns cloudflare {env.CLOUDFLARE_API_TOKEN}
    }
    reverse_proxy 127.0.0.1:1480
}
```

Parcela trusts `X-Forwarded-Proto` and `X-Forwarded-Host` from loopback, so the app sees the original scheme and hostname. [Check who can reach the app](/docs/shared-machines#choose-who-can-open-the-app) before sharing.

`PARCELA_DOMAIN=dev.example.com` works like `--domain dev.example.com`. Repeat the flag or separate domains with commas to use several domains on the same port. For your account’s primary checkouts, save a default with [`parcela config add sharing.domains dev.example.com`](/docs/cli#config). Keep domains out of `parcela.yaml`. Use `--no-share` for a local run.

### Let the dev server accept the names

Dev servers such as Vite and Rails refuse hostnames they do not know. Parcela puts the shared ones in `PARCELA_SHARE_HOSTS`, separated by commas. For Vite:

```js
server: {
  allowedHosts: (process.env.PARCELA_SHARE_HOSTS ?? '').split(',').filter(Boolean),
},
```

The publishers show up in `parcela status --current` and `parcela logs` as `parcela-lan-<service>` and `parcela-tailscale-<service>`. `--domain` has no publisher: the proxy serves its names. A link that the app builds from `PARCELA_URL` still points at `.localhost`, which other devices cannot open.

### Stop sharing

Run `parcela down` in the shared checkout. This stops the environment and its mDNS or Tailscale publishers. To keep the app running locally, start it again with `parcela up --detach --no-share`. This overrides environment variables and host sharing defaults. Omit other sharing flags when using `--no-share`.

Check `parcela status`. For Tailscale, also check `tailscale serve status` to confirm the run's ports are gone. Parcela leaves unrelated serve configuration alone.

If a device cannot connect, see [shared URL troubleshooting](/docs/troubleshooting#another-device-cannot-open-a-shared-url).
