---
name: parcela
description: "Use Parcela to create, snapshot, restore, inspect, start, stop, restart or recover named local development environments, retrieve service URLs and logs, share one with other devices on request, and run explicitly configured project tasks. Use for Parcela operations, not terminal layout, VCS history or implicit application setup."
---

# Parcela

Parcela runs the services in one checkout's `parcela.yaml` and gives each HTTP service its own HTTPS URL. Parcela runs the processes. The project's `parcela.yaml` owns commands, data and anything with external effects.

This skill does not grant permission to start services, process queues, run migrations, change trust or share an environment beyond this machine. Follow the user's authorization and the project's instructions. Do not print credentials, `.env` contents or full process environments.

## Identify the installed build

Read `parcela --version` and `parcela --help` before choosing commands. For an administrator-provisioned build with a `-native` version, use only the commands in this section. It runs its own HTTPS proxy and is restricted to disposable test installations.

- Run `parcela --json doctor` to inspect enrollment, listener, account agent and certificate status. An idle agent can start on demand. Report an unavailable service to the administrator. Never elevate a checkout build, install a second copy, change trust or attempt a fallback.
- Use `parcela -C "$CHECKOUT" --json status` for a path or `parcela -w "$WORKSPACE" --json status` for a registered ID. Outside a checkout, bare `parcela --json status` lists registered workspaces. Each has a workspace ID, run, state and endpoints. Treat local application URLs as visible to trusted users of this computer.
- For a specific active workspace, `parcela -w ID --json status --wait` waits for a new owner heartbeat and renewed HTTP routes. A process being ready alone does not establish that a URL works. In **Routes**, a reserved name without a current service stays inactive until the service returns or the owner retires the checkout.
- Keep native `parcela.yaml` focused on services, hooks and data. Use the project’s own tools for one-off tasks. The native config and status contracts live in `specs/schema/` in the source checkout. Never send private files to an external validator.
- Check `services[].exit_issue` alongside `exit_code`. An HTTP server that stopped with code 0 is unavailable. For a failed check or an unknown exit, read `parcela -w ID logs SERVICE`. Preserve healthy siblings.
- Run `parcela --json init` to inspect an existing project offline. Review declared commands and hooks, readiness, dependencies, referenced variables and snapshot paths. Keep commands private. When no file exists, preview `parcela init --command '...'` before saving with `--write`. Check loopback binds separately.
- `parcela create NAME` makes a stopped sibling. Before creating a detached worktree, Git projects require local HEAD to contain a valid `parcela.yaml` with the same project ID. If preflight fails, explain which commit needs attention. jj can snapshot uncommitted changes, so create a jj workspace only on an explicit request. The local owner dashboard can create Git worktrees and register existing Git or jj siblings. A paired dashboard can inspect the list. Never delete a retained checkout on error.
- Use `parcela --json status --worktrees` for read-only discovery. After an approved move of a stopped checkout, use `parcela -w ID reconnect PATH` only if the original directory and VCS identities are intact. Never substitute a copy or delete source to resolve a conflict.
- If a repeated `up` reports a saved plan, keep the observed run and sharing deadlines intact. Inspect the manifest and private inputs before another start. Never print input values.
- A native final teardown can permanently delete data. Only the owner should choose **Review teardown** and **Run teardown** on the host. Inspect `teardown` and `teardown_error` in JSON status. Use `logs hooks_teardown` with the exact workspace ID and redact private values. A cancelled hook may have partial effects. Never retry it or authorize retirement automatically.
- For `preparation_pending` inspect `doctor` and the edge. For `retirement_pending` have the owner review **Finish retirement** in the dashboard. Never reset the account catalog. If the run identity is uncertain, only withdraw sharing for the exact ID with `parcela -w ID unshare --if-run RUN`. Do not assume permission to stop or replace a process.
- When authorized to start the native app, run `parcela up` from the checkout with its usual tools active. A new start remembers eligible `PATH` directories there. Dashboard starts and a start from elsewhere use that checkout's saved list. Commands have a private `HOME`. For an explicit override or credentials, explain `parcela init --inputs` to the owner. It registers the checkout without launching services. The owner can create the private mode 600 JSON file. Strings set literal values, null removes a variable. Never read, collect or print credential values.
- With authorization, run `parcela -C "$CHECKOUT" --json up` and wait for verified readiness. To monitor a run use `status --wait`. Read bounded output with `logs SERVICE -n 40` and redact secrets. Stop the specific run with `parcela -w "$WORKSPACE" down --if-run "$RUN"`. If ownership is uncertain, leave the state intact for inspection.
- For the native candidate, check `account_settings` in `parcela --json doctor` and `data_location` on each workspace. The optional owner file `~/.config/parcela/config.yaml` accepts version 1, `max_runs` within the machine limit and `data_location` (`installation` or `home`). A changed default applies to newly registered storage only. On `account_config_invalid` have the owner check the private file. Do not overwrite previous settings or move existing data.
- On `retained_data` stop before setup. Have the owner inspect the original storage, snapshots, volumes and hook effects under **Start** in the local dashboard. A changed match can require a second review of an existing directory. Never choose **Use empty data**, **Keep workspace data** or remove retention notices on their behalf.
- Have the owner open `parcela ui` privately for dashboard actions. Never paste its single-use sign-in link. Keep account approvals off app origins. The optional Linux `native-review` build links the selected owner to a private, read-only **Pull requests** inbox. An administrator configures one exact operator hostname with private DNS and TLS, plus allowed peers. A read-only inbox needs no preview wildcard. Never read its GitHub credentials. The inbox build cannot start a PR guest. The separate `native-review-vm` build is for the networkless nested KVM test only. A private inbox link, reviewer login and a successful source check do not approve a launch. Never execute a PR on the host as a substitute. The isolated review service asks the reviewer to check the exact revision and agree to running its scripts in the browser. Keep Stop available on the trusted tab. Closing the app tab does not stop its VM. Report unconfirmed GitHub token cleanup to the operator without requesting or displaying credentials.
- On an approved disposable Linux `native-tailnet` installation, `parcela doctor` reports private readiness. Only the enrolled user may open `parcela ui --pair` in a trusted server terminal, compare the network identity and code, and approve their browser. Never collect codes, passkeys or enrollment keys. `parcela ui --devices` lists approvals and decisions. A `pending` result from an explicitly authorized `ui --revoke NODE` means suspension is durable but removal still needs confirmation after reconnection.
- When an authorized administrator sees a blocked `install --plan` or `uninstall --plan`, report the affected logins and any Linux `boot_changes`. The JSON error on stderr carries `preview` and `blocking_accounts`. Have each owner review their runs. Never stop every workspace just to clear a plan.
- An enrolled installation contacts the tailnet on uninstall even when access was disabled. Keep failed logout receipts and ask the administrator to check the exact device. Never attest to external removal for them or sign out the host daemon.
- Always name the service in noninteractive or JSON share calls. A paired dashboard's **Host only** URLs belong to the remote host. For an explicitly authorized private app, inspect `tailnet_candidate` and `tailnet_apps`. An administrator must confirm the Service and sole host or the operator zone. Use `parcela -w "$WORKSPACE" --json share tailnet "$SERVICE"`. Wait for `published` and have the owner approve visitors separately. A paired dashboard grants no app access. Report missing approvals, required restarts and unconfirmed withdrawals. For an app denial after approval, have the owner check **Browser access** for the latest app response and verify the exact allowed host. Never infer successful delivery from an HTTP status. Do not substitute a different network, use a host daemon or create a public link.
- Only in an approved isolated LAN test, verify that `parcela --json doctor` reports a permitted `lan` network. After explicit authorization to share one live endpoint, run `parcela -w "$WORKSPACE" --json share lan "$SERVICE"`. Wait for `shares[].state` to be `published` and report the exact URL and expiry. The owner compares the certificate fingerprint and browser code privately. Never approve on their behalf. Use `parcela -w "$WORKSPACE" unshare --if-run "$RUN"` only when authorized to end all grants for that run. Use **Manage access** for a single grant. Report pending mDNS cleanup and any unverified visitor behavior. Never switch networks or restart implicitly.

The rest of this guide covers the released Caddy-based CLI.

## Pick the target

Run `parcela --help` or `parcela <command> --help` for syntax. Output is JSON when stdout is not a terminal; pass `--json` whenever you parse it. `url` and `logs` always print plain text.

Set `CHECKOUT` to the absolute path of the checkout the user means. Never infer it from a focused terminal or a branch name.

```sh
parcela --json status
parcela --json --path "$CHECKOUT" doctor
parcela --path "$CHECKOUT" status --current
```

- `status` (alias `ls`) returns `.workspaces`, each with `.workspace.id`, `.workspace.source`, `.workspace.role` and live status. Inside a project it also returns `.unregistered`: worktrees never started, with the URL `up` would give them. Listing registers nothing.
- `status --current` or `--workspace ENV status` returns one environment's `.workspace`, `.url`, `.state` and `.processes`.
- `ui` prints a private, single-use sign-in link that expires in five minutes. Have the owner run it and open it privately. Never paste the URL into chat or logs. Local app controls require separate approval on the dashboard.
- Processes get `BROWSER` as `parcela browse`. Top-level page loads get a debug menu, added by the proxy unless `parcela config set badge false`. On `.localhost` names: what the app opened, and that page's own environment with restart, stop and its process logs. On domain names it is read-only: state and links to the project's running environments. On LAN names only approved devices get it, read-only: that environment's name and state and the root certificate to download, nothing else. Projects need no script tag.
- `doctor` returns `{ready, checks: [{name, ok, detail, fix}], notes, recent_problems}` and exits 1 until ready. `recent_problems` lists the last day's errors from the proxy and owner logs; they do not fail it. Report failed checks and their `fix`. Do not apply a fix that installs tools or changes trust without authorization.

From another directory, target an environment by its ID: `parcela --workspace "$ENVIRONMENT_ID" status`. `--workspace` also takes the environment's URL or hostname, such as `signup-shop`, or its name when only one environment has it; prefer the ID in scripts. `--path` and `--workspace` conflict. Keep any `--state-dir` on every call.

For a new integration, `parcela init --prompt` prints the setup checklist. Inspect the repository's actual process and dependency configuration. Propose what is shared and what is private before changing it. With PostgreSQL, prefer one verified local server with a database per environment when compatible. Use a short prefix and `PARCELA_ENVIRONMENT_ID`, and verify the effective database in the web, worker, migration and test processes. Separate schemas require explicit app support. Do not add automatic database deletion or grant privileges implicitly.

Preview the YAML with `parcela init --dry-run` before writing. If the checkout has no `parcela.yaml` and the user asks to configure it, `parcela init` writes a minimal one with a guessed command. Review the guess with the user. If detection fails, `init` writes nothing. Use `parcela init --command CMD` with the project's dev server listening on `127.0.0.1:$PORT`. Never serve the checkout root as a fallback. `init` never overwrites a file.

Use `parcela --json --path "$CHECKOUT" context` to see dependencies, hooks, readiness checks, planned URLs and minimum port demand before registration. Inspect sharing separately. Neither preview starts services or reserves resources. Compare `active_environments` and `environment_limit` before planning parallel starts. Do not change an account limit without permission.

## Names and data

The main checkout gets the project URL. A linked jj workspace or Git worktree gets its own name on its first `up`; `--name NAME` picks one, and `--primary` gives the project URL to a checkout only when the user intends that. Names stay after the first `up`.

A separate URL does not separate databases, uploads, secrets or queues. Read the project's `parcela.yaml` and instructions before the first `up`, and refuse to start until its data bindings suit the request. https://parcela.run/docs/frameworks shows per-environment SQLite, PostgreSQL, Redis and uploads, and host checks for common frameworks; propose such a change rather than make it unasked.

`up` runs `hooks.setup` on an environment's first start and `hooks.prestart` on every start. Tell the user what they will do, such as installing packages or migrating. `up --setup` reruns setup; use it only when asked. Do not run preparation commands that `parcela.yaml` does not declare.

For an authorized directory move, stop the original environment first. Run `parcela --path "$CHECKOUT" register --reconnect "$ENVIRONMENT_ID"` from the new checkout before starting it or pruning missing registrations. Stop if Parcela cannot verify the original directory. Never remove a registration to bypass a mismatch.

## Create a disposable test environment

Only when checkout creation is authorized:

```sh
parcela --json --path "$CHECKOUT" create trial
```

Keep `.workspace.id`, `.workspace.source`, and `.checkout.revision` from the response. Plain `create` registers a stopped preview. If authorized to start the selected revision and its setup commands, add `--up` to wait for a detached run. Use `--no-share` for a local-only start. Inspect `.live.state` and `.session` in the same response. It uses jj when present, never falls back to Git after a jj failure, and otherwise creates a detached Git worktree by default. Use `--new-branch NAME` for a requested new Git branch, optionally with `--revision REV` as its base. Use `--branch NAME` only for an existing local branch. Never discard another worktree to free a branch. Git defaults to `HEAD`; jj defaults to `@` and snapshots according to its normal rules. Use `--revision REV` or `--directory DIR` only for the requested source and destination. Existing destinations and names are refused. Do not copy ignored secrets yourself as a workaround.

Use `--workspace "$ENVIRONMENT_ID"` for every subsequent operation. `doctor` accepts that selector too. A failed creation may retain a checkout; report its path instead of deleting or silently reusing it.

## Reproduce declared data

Read `data.files`, `data.sqlite`, setup hooks and seed/export/import tasks first. Snapshots include only declared paths under `PARCELA_DATA_DIR`; they do not establish that external databases or queues are isolated. Declared application records may still be sensitive.

With explicit permission to capture the selected stopped environment:

```sh
parcela --workspace "$ENVIRONMENT_ID" snapshot baseline
parcela --json --path "$CHECKOUT" create trial --from baseline
```

SQLite uses a consistent backup, including WAL contents. Snapshots reject linked paths, common secret files and raw SQLite file copies. Names are immutable. `restore baseline` fills only a fresh registered environment with no data directory; never remove existing data to make it pass. Restore starts nothing and does not mark setup complete. Review the next start's setup and migration commands for their effects on restored data.

Seed and external data operations remain project-defined tasks, such as `parcela --workspace "$ENVIRONMENT_ID" task seed`. Do not infer permission to run them from permission to create a checkout. `down` stops the selected graph; `rm` still retains source and, without `--data`, runtime data. There is no implicit source or snapshot deletion.

## Start and verify

```sh
parcela --path "$CHECKOUT" up --detach
parcela --path "$CHECKOUT" status --current
parcela --path "$CHECKOUT" url api
```

- When another process is starting the checkout, `parcela --json --workspace "$ENVIRONMENT_ID" wait --timeout 30` observes that run. Read `diagnostic` on failure. A deadline expires with code 124. Inspect a replacement run before waiting again.
- If the environment is already `ready`, reuse it unless the user asks for a restart. `up` on a ready environment prints its URLs and exits 0.
- `parcela ui` and `up` with HTTP services start the account’s server on demand. It runs the dashboard and supervises the shared HTTPS proxy. Watcher-only environments need no proxy or certificate trust. Check status with `parcela server`. Do not stop or restart it unless asked.
- Use the URLs Parcela returns; they carry the proxy port (`:1443` by default). Use declared service names, never an assumed port.
- `state: ready` means hooks completed, services started, and explicit readiness checks passed. Watcher-only environments have no URL; use process status and logs to verify them. For HTTP verification, request the application path over the returned HTTPS URL with `curl --cacert "$(parcela trust --print)"`. Never disable TLS verification.
- `parcela trust` changes system trust; run it only when the user asks. Without a terminal, `up` never trusts anything itself. `parcela relay install` adds a system service and `parcela autostart enable` a login service; same rule.
- If an HTTP environment needs Caddy and it is missing, report it. Do not install software, start Docker or a GUI, change firewall rules or take over a busy port.
- `run -- ARGV` runs one foreground command as the only web service. It is not a substitute for `up`.

Report the environment ID, the URLs, what you verified and what you did not.

## Share with other devices

Only when the user asks for it, for the environment they name:

```sh
parcela --path "$CHECKOUT" up --detach --lan        # https://<name>.local:1443 on the same network
parcela --path "$CHECKOUT" up --detach --tailscale  # https://<machine>.<tailnet>.ts.net on the tailnet
parcela --path "$CHECKOUT" up --detach --domain dev.example.com  # https://<name>.dev.example.com via the configured domain listener
```

For a bounded preview use `up --ttl 30m`. The deadline includes startup. Expiry stops services and retains data. Read the actual URL after startup because inferred preview names can gain a numeric suffix.

Domain visitors can use the app, including writes. `sharing.pair_domains` requires browser approval for domain routes. Verify the intended visitor before approving. Never run incoming pull requests automatically.

Check `parcela sharing --name review` before starting a preview. Saved sharing defaults apply to primary checkouts unless `sharing.previews` is on. Explicit sharing flags and environment requests select the entire set of transports. A plain restart retains existing sharing. Use the reported URL. Shared URLs appear under each service in `up` and `status` output, and in `.live.endpoints.<service>.shared`. Sharing lasts for that run and `down` ends it. Run `parcela sharing` with the intended sharing flags before starting. It shows the effective domain, LAN and Tailscale choices for a new run, including account and environment defaults, without starting anything. `--no-share` disables all sharing; use `restart --no-share` to withdraw an existing shared run. Do not add sharing defaults or change `parcela config` unless asked. Never use Tailscale Funnel. A `--lan` device sees a pairing page until the user approves it on this machine; an approved device reaches the app as a loopback request, as trusted as this machine, so never approve devices yourself. `--domain` (repeatable) serves plain HTTP on `127.0.0.1:1480` (`--domain-port`) for a front proxy the user already runs; do not set up that proxy or its DNS unasked. A dev server that rejects the host needs `PARCELA_SHARE_HOSTS` in its allowed hosts; that is a project change, so propose it rather than make it unasked.

A Tailscale Service binding (`sharing.service`) selects direct TLS for an operator-assigned domain. Use `--domain` for that path. `--tailscale` publishes a separate temporary Serve URL without domain pairing. The optional shared Linux LAN relay needs an enrolled `sharing.lan_alias` and `sharing.lan_relay`. Check reported URLs and route health instead of guessing a hostname. Do not install relays, enroll accounts or change grants implicitly.

## Diagnose

```sh
parcela --workspace "$ENVIRONMENT_ID" status
parcela --workspace "$ENVIRONMENT_ID" logs api --tail 100
```

`logs` without a name prints every process, each line prefixed with `name |`. `logs --follow` streams until interrupted, so do not use it in a command that must return.

If `status` says `unknown`, retry the probe. For an `interrupted` run, follow the `recovery` recommendation. With `adopt` and permission to start, `up --detach` can take back surviving services. With `inspect`, report the diagnostic. Only release an old reservation with explicit permission and the exact `-w UUID down --release-stale RUN` command from status. If it says the run was being stopped, run `parcela down` first. When Parcela refuses, report its message. Never kill processes by PID, use broad `pkill`, delete sockets or locks, or edit the state directory.

Before removing a registration, inspect `parcela --json --workspace "$ENVIRONMENT_ID" rm --dry-run` with the intended flags. Check planned hooks, Compose cleanup and runtime data. For Git worktrees, report `planned[].git.changed`, `untracked` and `ahead` when available. The comparison uses the local upstream ref and never fetches. Treat unknown or null values as unverified. The preview cannot authorize removal or guarantee that cleanup will succeed.

## Restart, stop and tasks

Only for the environment the user selected:

```sh
parcela --workspace "$ENVIRONMENT_ID" restart --detach
parcela --workspace "$ENVIRONMENT_ID" down
```

- `restart` checks the replacement configuration, tool environment and ports before stopping the current run. Hooks and service starts can still fail after shutdown. For a requested single service, check `processes[].restartable` in status. Run `parcela --workspace "$ENVIRONMENT_ID" restart SERVICE` with no flags. It reuses the run settings and skips hooks. Replacing an HTTP service briefly withdraws all HTTP routes of that environment. Check the result and logs before retrying. Never expand a failed service restart to a whole-run restart without permission.
- Use `parcela status --idle 2h` to review private HTTP previews. Open tabs and API use can go undetected. Only with explicit authorization for a selected preview, run `parcela --workspace "$ENVIRONMENT_ID" down --idle 2h` to recheck it before stopping.
- `down` stops the services and keeps source and data. Do not stop other environments as cleanup. A refused stop is not a successful one.
- `down --all` stops the project's environments and `--all-projects` every one; use them only when asked.
- `rm` forgets a stopped environment and frees its URLs; `rm --prune` does so for every one whose checkout is gone. Both keep the runtime directory unless given `--data`, but `hooks.teardown`, if declared, runs first and may delete data; read it before `rm`. `rm --orphans` lists runtime directories no environment owns, and `rm --orphans --data` deletes them. Use them, and `--data` above all, only on an explicit cleanup request.
- Before `task NAME -- ARGS`, read that task's command and effects in `parcela.yaml`. Extra arguments require a command list such as `command: [bin/rails, test]`. Shell strings take no extra arguments. Run only the requested task.

## CLI updates

For upgrades from 0.13 or earlier to 0.14, plan an interruption. Follow https://parcela.run/docs/faq#upgrade-parcela. With permission, stop each affected HTTP checkout with `parcela down` before updating, then run `parcela server refresh` once per account. Restart only the requested environments with the intended sharing flags. Sign in to the dashboard again and pair LAN browsers again.

For compatible upgrades, `parcela upgrade` updates an install.sh installation and refreshes an older running proxy automatically. Homebrew and Cargo installations print their own update command; `parcela server refresh` or the next `up`, full `restart`, `run` or `ui` refreshes an older proxy after that update. App PIDs, data, hooks, the CA, and the front door stay in the same run. URLs briefly disconnect while routes return. Stopped proxies stay stopped. Do not run an extra proxy restart as an upgrade step.

Mise installations use the version selected by mise and skip release prompts. `parcela doctor` identifies the selected executable and running proxy version. Switching between builds of the same version keeps the proxy until an explicit `parcela server refresh`, which ends dashboard sessions.

Interactive commands offer stable-release updates at most once a day. Piped commands, `--json`, internal owners, and shutdown commands never check or prompt. `PARCELA_NO_UPDATE=1` disables release checks, while local proxy maintenance still happens. Existing CLIs without this behavior need one explicit upgrade. Do not install or upgrade the CLI unless the user asks.

## Limits

Parcela is a local development runner, not a sandbox. It does not snapshot undeclared or external data, transfer secrets, or prove browser trust. This skill and `--help` are not runtime proof.

Parcela sends anonymous usage data unless it is turned off (https://parcela.run/docs/telemetry). Leave `parcela telemetry` and `DO_NOT_TRACK` as the user set them unless they ask.
