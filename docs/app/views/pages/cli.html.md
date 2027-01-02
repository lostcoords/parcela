# CLI reference

Run `parcela --help` to check the commands available on your machine. Sharing and browser pairing need an [optional build](/docs/shared-machines).

Three words come up throughout this page. A **workspace** is Parcela's record of one checkout. A **run** is one start of that workspace. The **user service** is the background process that manages your runs.

Run `parcela` with no arguments to see status. Tables switch to stacked rows on narrow screens. Set `NO_COLOR=1` for plain text. Use `--json` for scripts that read individual fields.

## Select a checkout

Run commands from the project directory. Use `-C PATH` to target a different directory or `-w ID` to select an existing registration, including a missing checkout. Use `--help` for the flags in your installed build.

```sh
parcela -C "$CHECKOUT" --json status
parcela -w "$WORKSPACE" status
```

In the examples, `CHECKOUT` is a directory. Find the full `WORKSPACE` and `RUN` IDs with `parcela status -v` or `parcela --json status`. A workspace can outlive many runs.

## init

| Command | Effect |
| --- | --- |
| `parcela init` | Reviews existing project commands offline. With no file, shows how to get started. |
| `parcela init --prompt` | Prints setup instructions for a coding agent. |
| `parcela init --command 'bin/web'` | Previews one HTTP service. Add `--name shop` to choose the project label. |
| `parcela init --command 'bin/web' --write` | Writes a missing manifest. Check the health path before starting. |
| `parcela init --inputs` | Registers the checkout and prints the path for optional private inputs. It runs no project commands. |

## create

`parcela create NAME` creates a stopped sibling. Git uses detached `HEAD`. jj uses the current working copy. Read [Worktrees and agents](/docs/worktrees#create-a-checkout) before choosing a starting point.

## reconnect

`parcela -w ID reconnect PATH` reconnects a stopped registration to its original directory after a move. It checks the folder and repository identity.

## up

`parcela up` starts locally. It waits for readiness and prints the assigned HTTPS addresses. Your app keeps running after the command returns, under a process called the run supervisor. Repeating `up` while a run is active can return the existing plan. To apply edits to startup settings, stop the run first.

A new start inside the checkout saves the [tool directories](/docs/configuration#how-parcela-finds-tools) on your terminal's `PATH`. A dashboard start or a start from a different checkout uses the selected checkout's own list.

## status

`parcela status` shows the selected workspace's state and local URLs. Outside a project it lists the current account's registrations.

Use `parcela status -v` or `parcela status --verbose` for full workspace IDs and commands for a specific run. To list all checkouts in the repository, including unregistered siblings, use `parcela status --worktrees`. Add `-v` to include full IDs for registered checkouts.

`parcela status --wait` checks one active run. It waits for a fresh report from the run supervisor and confirmation of the HTTP routes. If the run changes during the wait, use the new status to decide what to do.

### Read JSON in a script

```sh
parcela -w "$WORKSPACE" --json status --wait
```

Check the exit status before using the result. JSON output includes full IDs without `-v`. The [status schema](/schema/native/status-v1.json) describes the selected workspace and account list. Discovery with `--worktrees` has a separate format.

| Field | Meaning |
| --- | --- |
| `workspace` | Stable registration ID. |
| `active`, `run`, `generation` | The active run and its generation. A stopped workspace may still name its last run. |
| `application_ready` | The app's own checks passed. |
| `ready` | The app and its local routes are ready. |
| `endpoints` | Service names, addresses and publication state. Check `route` before opening a URL. |
| `reason`, `waiting`, `services` | The failed or pending check and the affected service. |
| `shares` | Current grants. Each one shares a single service. Match the run and check publication before sending an address. |

## logs

`parcela logs` shows recent output. Pass a service name to narrow it down. The default is 100 lines and the maximum is 1000. Review output for secrets before sharing it.

```sh
parcela logs web -n 40
parcela -w "$WORKSPACE" logs hooks_teardown
```

## down

`parcela down` stops the selected run and ends its grants. To avoid stopping a replacement run, pass the ID you observed.

```sh
parcela -w "$WORKSPACE" down --if-run "$RUN"
```

The extra `--confirm-previous-stop` flag is only for [a specific recovery after reboot](/docs/troubleshooting#an-old-stop-is-still-pending). It acknowledges external cleanup without replaying an uncertain service command.

## ui

Run `parcela ui` in a private terminal. On a local installation, open the one-use link on the computer running Parcela. A `.localhost` address in an SSH session won't reach the server from your laptop.

With [private access](/docs/shared-machines#pair-a-browser-over-ssh) enabled for your login, the terminal shows the verified Tailscale address. Bookmark it. Choose what to do next.

| Press | Result |
| --- | --- |
| `p`, then Enter | Pair a browser. Keep the terminal open until you approve the matching code. |
| `l`, then Enter | Create a one-use link for a browser on the server. |
| Enter | Finish without creating a link or starting a pairing request. |

The `--pair`, `--devices` and `--revoke` flags exist only in the Linux build with private access. The shortcut `parcela ui --pair` starts pairing directly. Use `parcela ui --devices` to list control devices. Use `parcela ui --revoke NODE` to withdraw a device's access. App visitors have separate approvals.

Use `ssh -t HOST parcela ui` for the menu. Use `ssh HOST parcela ui` without a terminal to print the private bookmark. If private access is unavailable, the command stops. A local pipe outside SSH or `parcela --json ui` requests a **local sign-in link**. Keep the URL and the JSON `launch` field private. To read the private address in a script, check `remote_dashboard.ready` in `parcela --json doctor` before reading `remote_dashboard.url`.

## doctor

`parcela doctor` checks the installation, identity and listener. It can report an idle user service without starting it. With `--json`, read `ready` and `next` even if the command succeeds.

## share and unshare

The standard build runs apps locally and can't share them. With a build that includes sharing, the installation must also permit the selected [private network](/docs/sharing). Name the HTTP service in scripts. An interactive terminal can offer a choice.

```sh
parcela share lan web
parcela --json status
```

Use `parcela share tailnet web` for the optional embedded device. A service can have one external audience at a time.

To end just one share, find the service in `shares`. Use its `id` as `GRANT` and its `run` as `RUN`. The human-readable status also prints the complete command.

```sh
parcela -w "$WORKSPACE" unshare --grant "$GRANT" --if-run "$RUN"
```

For a single grant, `--if-run` is required. To end every grant for the selected run, omit `--grant`. Both forms keep local services running.

## config

Use [the project file and private account settings](/docs/configuration). The dashboard shows your settings and the administrator's limits separately.

## trust

`parcela trust --print` shows the certificate path. `parcela trust --export` prints the public root in PEM format. Neither changes trust.

Compare the fingerprint with the administrator's record before running `parcela trust` interactively. To remove one known root, use `parcela trust --remove FINGERPRINT` with its 64 lowercase SHA-256 hex digits. Both changes need operating system approval.

## install and uninstall

Only the administrator runs these commands. See [Installation](/docs/installation) for artifact verification and an example policy.

| Option | Use |
| --- | --- |
| `install --plan` | Preview the complete request. Include all intended options in the plan. |
| `--account LOGIN` | Enroll a login. Repeat for another developer. Use `LOGIN=ALIAS` to select the account label. |
| `--disable LOGIN`, `--reenroll LOGIN` | Withdraw an enrollment or replace a disabled one with a fresh identity. |
| `--port PORT` | Use 443 or a port at or above 1024. The default is 1443. |
| `--dashboard-443 true`, `--dashboard-443 false` | Add or remove the [dashboard shortcut](/docs/installation#dashboard-shortcut) on loopback TCP 443 while keeping the main HTTPS port. |
| `--backend-first`, `--backend-last` | Set the inclusive range for application ports. |
| `--streams`, `--max-runs`, `--max-names` | Bound concurrent requests, runs and name reservations for the selected accounts. |
| `--policy FILE` | Read a protected policy from an absolute path. |
| `--rotate-intermediate` | Renew the signing certificate while keeping the installation root. |
| `uninstall --plan` | Inspect the removal plan and retained data. Run `uninstall` only after reviewing it. |
