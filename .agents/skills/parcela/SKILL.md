---
name: parcela
description: "Use Parcela to inspect a development checkout, create a Git worktree or jj workspace, start or stop services, check HTTPS and logs, or diagnose a failed run. Covers native installations and the published Caddy CLI."
---

# Parcela

Start with `parcela --version` and `parcela --help` on the machine that holds the checkout. If the version contains `-native`, use the native steps below. For the published 0.14.x CLI, skip to [Published CLI](#published-cli).

Use the full path the user selected for `CHECKOUT`. Check the project's instructions and the active revision before running code. A separate worktree still has its owner's file permissions. Never start an unfamiliar PR on the host. The private PR inbox can list revisions. Only isolated tests run previews in a VM.

Establish which operations the user approved. Creating a checkout, starting workers, migrating data, changing trust and sharing an app have different effects. Keep dashboard links, commands containing secrets, sign-in codes and private input values out of reports. Preserve the user's telemetry preferences.

## Native build

### Identify the checkout

```sh
parcela --json doctor
parcela -C "$CHECKOUT" --json init
parcela -C "$CHECKOUT" --json status
```

Check `ready` and `next` in the doctor output. The user service for this OS account can be idle before the first run. If enrollment changed, a new login may be needed. Look for an older executable with `type -a parcela`. Never change account directories or their permissions to work around an enrollment failure.

An existing `parcela.yaml` gets an offline review. Check commands, hooks, working directories, readiness, dependencies, variable names and data paths. With no file, use `parcela init --prompt` or preview `parcela init --command 'bin/web --host 127.0.0.1 --port $PORT'`. Add `--write` only to save a reviewed new file.

Use `parcela status` for a quick look at state and local URLs. In a terminal, `parcela status -v` shows full workspace IDs and commands for a specific run. Scripts should use `--json` for full details.

For a dashboard handoff, ask the owner to select the project under **Projects** and match the checkout path. Each web service lists its local URL and any shared address. The owner can confirm the workspace and run IDs in **Technical details**.

A single workspace result has a `workspace` ID. Keep it as `WORKSPACE`. Outside a project, `parcela --json status` lists the account's registrations. A workspace can be stopped and still show its last run. Check `active` before using `run` as `RUN`.

### Create or find a sibling

Use `parcela -C "$CHECKOUT" --json status --worktrees` for read-only Git or jj discovery. For a terminal listing with full IDs, use `parcela status --worktrees -v`. Match the full path and revision. Never snapshot a working copy during discovery.

With authorization, run `parcela -C "$CHECKOUT" --json create trial`. Git creates a detached worktree from the checked commit. jj creates a workspace from the working copy. Follow the returned path to the new stopped checkout. Review it again before starting. A local or paired owner can use **New worktree** for Git or **New workspace** for jj. Dashboard jj creation uses the recorded revision and leaves pending edits out. After an approved move, reconnect only the original stopped directory with `parcela -w "$WORKSPACE" reconnect "$CHECKOUT"`.

### Check data and tools

Read `account_settings` in doctor and `data_location` on the workspace. The optional `~/.config/parcela/config.yaml` sets account defaults within the machine policy. A saved data location stays with the checkout.

Two checkouts can still use one database, queue or upload store. Check every destination. Keep credentials out of source control. `parcela init --inputs` registers the checkout and prints the location of an optional private `environment.json`. Use mode `0600`. Never copy private inputs from another checkout or print their values.

Start inside the selected checkout with its usual tools active. A fresh `up` remembers eligible tool directories from the terminal's `PATH`. A start from the dashboard or another directory uses that checkout's saved list. The project may extend `PATH`. A private `PATH` takes precedence. Apps get a separate home directory and cache. The default locale is `C.UTF-8`. Don't load a shell profile or forward the login environment.

### Start and verify

If the intended run is already ready, reuse it. For an approved new run, verify the checkout path and then start it.

```sh
(cd "$CHECKOUT" && parcela --json up)
parcela -w "$WORKSPACE" --json status --wait
```

Use the workspace ID from `up` if this is the first registration. Check the result and exit status. If `run` or `generation` changed, inspect the replacement before acting. Repeating `up` can return an existing plan. It doesn't apply new settings to a running service.

- `application_ready` describes the application. `ready` includes its local routes. Check `endpoints[].route` for each assigned URL. A reserved address can be inactive.
- For an HTTP check, use the returned hostname and port, the intended path and the verified installation CA. Report browser trust separately. Never bypass verification or install trust for a test.
- For workers, check `services`, `waiting`, `reason`, `exit_issue` and `exit_code`. A server that exits successfully can still leave its URL unavailable.
- Use `parcela -w "$WORKSPACE" logs "$SERVICE" -n 40` for a bounded excerpt. Redact secrets. Keep the original output private. In the dashboard, **Logs** beside a service opens its output. **Older** and **Newer** navigate retained pages. **Follow** pauses when you scroll up. Filter searches the current page.

### Stop or recover

**Stop** keeps the registration. **Remove checkout** opens a review. **Remove from Parcela** keeps the folder and releases the local addresses. Never infer permission to delete a folder or run a final teardown from a request to stop or unregister. **Review folder deletion** and **Delete worktree and folder** apply to the entire linked folder. An interrupted deletion is never repeated by **Finish retirement**.

```sh
parcela -w "$WORKSPACE" down --if-run "$RUN"
```

Match the run immediately before stopping it. This ends its grants and keeps the checkout and data. If the owner or generation changed, inspect status again. Never signal a process from a stale PID or discard a registration to clear an error.

| Observation | Response |
| --- | --- |
| `tool_path_unavailable` | Restore the original tools for a pending custom stop. For a stopped app, select the tools in its checkout and start there. |
| `cleanup_failed` | Inspect the stop command, logs and external effects. Restore the reviewed inputs before an authorized retry with the same `--if-run`. |
| A pending stop after reboot | Check outside effects with the owner. Only the owner can confirm previous cleanup. Avoid replaying a command with an uncertain result. |
| `preparation_pending` | Check doctor and the HTTPS edge. Preserve the account catalog. |
| `retained_data` | Stop before setup. Have the owner inspect storage, snapshots, volumes and earlier hook effects in the local dashboard. |
| `retirement_pending` | Have the owner review **Finish retirement**. Retirement can release names. A final teardown can delete data. |
| A failed final hook | Check `teardown`, `teardown_error` and `logs hooks_teardown` on that workspace. Never repeat a final hook automatically. |

### Keep access private

Have the owner run `parcela ui` in a private terminal and choose `l` if prompted for a local link. A `.localhost` link works only on the server itself. Piping the command outside SSH or requesting JSON creates a local sign-in link. Plain `ssh HOST parcela ui` without a terminal returns the verified private bookmark when available. Never send it to another device or include it in a report. Keep the JSON `launch` field private too.

For the optional private dashboard pilot, the administrator must enable the installation's embedded Tailscale device and approve the owner's account. Check the private dashboard URL and certificate with `parcela doctor` on the host. For first use have the owner run `ssh -t HOST parcela ui --pair` and choose **Pair this browser** at the verified address. Never start a pairing window for a simple address lookup. Leave the comparison and personal approval to the owner. Anyone able to use the approved browser profile on this device can manage that account. Use the bookmark in the same profile. Pairing grants no app access. **Host only** links belong to the server.

For an explicitly authorized share, confirm the installation, network, service, run and audience. Check `lan` or `tailnet_candidate` and `tailnet_apps` in the relevant output. Confirm the operator zone or exact Service assignment with the administrator. Select only the command for the approved audience.

```sh
parcela -w "$WORKSPACE" --json share lan "$SERVICE"
parcela -w "$WORKSPACE" --json share tailnet "$SERVICE"
```

Wait for publication in `shares`. The owner approves each visitor separately after comparing codes. Check **Browser access** and the allowed hostname if an app rejects a visitor. A response code alone can't confirm what the visitor saw.

To end one share, match the service in `shares`. Use its `id` as `GRANT` in `parcela -w "$WORKSPACE" unshare --grant "$GRANT" --if-run "$RUN"`. Omit `--grant` only if the owner wants to end all shares for this run. Check withdrawal and report anything still pending. Never switch audiences, reuse a host daemon or enable public access.

### Plan an installation change

For a separately approved administrator action, review `install --plan` or `uninstall --plan` first. A blocked JSON plan reports `preview` and `blocking_accounts` on stderr. Check `boot_changes`. Ask affected owners to review active runs before stopping them.

Uninstalling Parcela can require signing out a previously enrolled device. Preserve incomplete logout receipts for the administrator. Never certify external removal on someone else's behalf.

## Published CLI

Use these commands only when `parcela --version` identifies the published Caddy build. Read `parcela COMMAND --help` for available flags. `parcela --skill` exports the bundled instructions.

### Inspect and start locally

```sh
parcela --json --path "$CHECKOUT" doctor
parcela --json --path "$CHECKOUT" context
parcela --json --path "$CHECKOUT" status --current
parcela --path "$CHECKOUT" sharing
```

Check preflight failures, dependencies, hooks, data and sharing defaults. `parcela init --dry-run` previews a missing manifest. `status` outside a project returns `workspaces`. Record the selected `workspace.id` as `ENVIRONMENT_ID`. Compare `workspace.source` to the requested directory.

For an approved local start, use `parcela --path "$CHECKOUT" up --detach --no-share`. If another process already started it, use `parcela --json --workspace "$ENVIRONMENT_ID" wait --timeout 30`. Exit 124 means the wait expired. Inspect `diagnostic` and verify the run identity.

Use `parcela --path "$CHECKOUT" url api` for the service named `api`. Check the actual HTTPS response. Worker-only environments can have no URL. `parcela server` inspects the account server. `parcela ui` gives the owner a single-use dashboard link. Keep it private.

### Reproduce data

With authorization, `parcela --json --path "$CHECKOUT" create trial` creates a stopped checkout. Keep `workspace.id`, `workspace.source` and `checkout.revision`. Review any setup, seed or migration task separately.

To copy declared data, inspect the stopped source and its snapshot policy. Use `parcela --workspace "$ENVIRONMENT_ID" snapshot baseline`, then `parcela --json --path "$CHECKOUT" create trial --from baseline` for a fresh target. SQLite needs a consistent backup including its WAL. Never raw-copy a live database. External services and undeclared files remain separate responsibilities.

### Diagnose and stop

Use `parcela --workspace "$ENVIRONMENT_ID" logs api --tail 100` for recent output. For `unknown`, recheck the probe. For `interrupted`, inspect `recovery` before adopting or stopping anything. Only restart a selected environment with permission. A replacement can fail after the original stops.

Use `parcela --workspace "$ENVIRONMENT_ID" down` for the selected checkout. Inspect `rm --dry-run` before removing a registration. Review every hook, Compose resource and proposed deletion. Avoid broad cleanup, pruning, task arguments, relay installation and autostart changes without authorization.

### Sharing and upgrades

Check `parcela sharing` before each start. Use `--no-share` for a local-only run. A domain route stays on loopback. For an approved private test, inspect the selected mapping and verify mDNS and Tailscale Serve cleanup afterward. Never enable Funnel.

Upgrading from 0.13 or earlier requires an interruption. Follow the [published upgrade guide](https://parcela.run/docs/released#upgrade-parcela). Confirm the executable and running proxy version with `parcela doctor`. Use the original package manager for managed installations.
