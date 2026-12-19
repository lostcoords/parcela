# CLI reference

`parcela [GLOBAL OPTIONS] COMMAND` acts on the current checkout unless another target is selected. With no command, it shows checkout status or the next setup step. Use `parcela -w ENV` to inspect another checkout from any directory. `parcela <command> --help` lists its public options.

## Global options

| Option | Meaning |
| --- | --- |
| `-C`, `--path DIR` | Checkout directory. Configuration lookup walks from this directory to its parents. Defaults to the current directory. |
| `-w`, `--workspace ENV` | A registered environment, from any directory: one of its URLs or hostnames, with or without `.localhost` or `.local` and the port, its name when only one environment has it, or its ID from `parcela status --json`. Conflicts with `--path`. |
| `--state-dir DIR` | State directory. Precedence is this option, `PARCELA_STATE_DIR`, `$XDG_STATE_HOME/parcela`, then `~/.local/state/parcela`. |
| `--json` | JSON output even in a terminal. |
| `--help`, `-h` | Help. |
| `--version`, `-V` | Version. |

## Output

Commands print text in a terminal and one JSON document when stdout is piped or `--json` is given. Exceptions are `url`, `logs`, `trust --print`, `trust --export`, `trust --fingerprint`, `skill` and `completion`, which print plain text, and `task` and `run`, which pass through command output. Errors go to stderr with the prefix `parcela:`. `up --detach` shows a progress line on stderr while it waits, in a terminal outside CI.

Colors appear only in a terminal. `CLICOLOR_FORCE=1` or `FORCE_COLOR=1` keeps them when output is piped, for `less -R` or CI logs; `NO_COLOR` turns them off and wins over both. Forcing colors never switches a piped command from JSON to text.

For example, `parcela status --current --json | jq -r .state` reads the environment state.

| Exit code | Meaning |
| --- | --- |
| `0` | Success. |
| `1` | Command failure, failed doctor check, stopped or unhealthy server for `server status`, an unset key for `config get`, or an environment that `down --all` or `--all-projects` could not stop. |
| `2` | Invalid arguments. |
| `124` | A task exceeded `timeout_seconds` or `wait` reached its deadline. |
| Other | Exit code from the command executed by `task` or `run`. |

## Environment variables

Parcela reads these from the shell that runs it. Variables it gives your processes are in [Configuration](/docs/configuration#environment-variables-parcela-sets).

| Variable | Effect |
| --- | --- |
| `PARCELA_STATE_DIR` | State directory, like `--state-dir`. |
| `XDG_STATE_HOME` | State directory is `$XDG_STATE_HOME/parcela` when neither `--state-dir` nor `PARCELA_STATE_DIR` is set. Must be absolute. |
| `PARCELA_CONFIG` | Host config file, instead of `$XDG_CONFIG_HOME/parcela/config.yaml` or `~/.config/parcela/config.yaml`. |
| `PARCELA_HTTPS_PORT` | Proxy port when neither `proxy.port` nor a saved port is set. |
| `PARCELA_LAN`, `PARCELA_TAILSCALE` | `1` works like `--lan` or `--tailscale` for `up` and `restart`. |
| `PARCELA_DOMAIN`, `PARCELA_DOMAIN_PORT` | Like `--domain`, comma-separated, and `--domain-port`. |
| `PARCELA_NO_TRUST` | Any value but empty or `0` stops `up` from offering CA trust. |
| `PARCELA_NO_UPDATE` | `1` turns off release checks and update prompts. |
| `DO_NOT_TRACK`, `PARCELA_TELEMETRY_DISABLED` | Any value but empty, `0`, `false` or `no` turns off [telemetry](/docs/telemetry). |
| `PARCELA_TELEMETRY_DEBUG` | Prints the telemetry event instead of sending it. |
| `NO_COLOR`, `CLICOLOR_FORCE`, `FORCE_COLOR` | Color control; see [Output](#output). |
| `CI` | Hides the `up --detach` progress line. |
| `BROWSER` | The browser `open` runs, instead of `open` on macOS or `xdg-open` on Linux. |

Parcela removes every `PARCELA_` variable, and `PORT`, from the environment of the commands it runs, so a variable meant for the CLI never reaches your app.

## init

```text
parcela init [--dry-run] [--name NAME] [--command CMD]
parcela init --prompt
```

`--prompt` prints the [setup prompt](/docs/getting-started#install-it-with-your-agent) as plain text, even when piped. Paste it into your coding agent from the project root. This option needs no configuration, writes no files and runs no services.

Use `parcela init --dry-run` to print the exact YAML before writing it. Add `--name` or `--command` to refine the result. With `--json`, read the `yaml` and `notes` fields. Previewing still checks for an existing manifest and never starts the command.

Writes a minimal `parcela.yaml` with one HTTP service, `web`, without replacing an existing file. Parcela recognizes direct Vite and Next.js dev scripts in `package.json`, Rails (`Gemfile` and `bin/rails`) and Django (`manage.py`). It chooses pnpm, yarn, bun or npm by lockfile. Custom scripts and commands with their own port flags need `--command`. If detection fails, pass `--command` to choose what runs. Review the generated command and [separate the app’s data](/docs/frameworks#separate-data) before starting. The reminder also appears in the JSON `notes` array. The project name defaults to the main checkout's directory name; `--name` sets it, turned into a DNS label.

## register

```sh
parcela register [--name NAME | --primary | --reconnect ENV]
```

Reserve the names for an existing checkout without starting the proxy, running setup or executing project commands. The same checkout keeps its ID on repeated calls. Use `parcela url` to inspect its address and `parcela up` when ready to start it. JSON output is the registered workspace, including its `id`, `label`, `role` and `hostname`. To release the names of a stopped checkout, use `parcela rm`.

After a [directory move](/docs/worktrees#move-a-worktree), run `parcela register --reconnect ENV` from the new location. Select a stopped environment by name, hostname or ID. Parcela verifies the original directory and project identity, then updates the path while preserving the registration. The command does not move source files or run project commands.

## create

```text
parcela create NAME [--directory DIR] [--from SNAPSHOT] [--up [--ttl DURATION] [SHARING FLAGS]]
                    [--branch BRANCH | [--new-branch BRANCH] [--revision REV]]
```

Creates and registers a stopped preview. Add `--up` to run the new checkout's setup and services in the background and wait for readiness. Check the selected revision's commands first. This uses the same [sharing settings](#sharing) as `up`. Add `--no-share` for a local run. Sharing flags require `--up`. If the local CA needs trust, run `parcela trust` separately.

Use `--new-branch feature/login` to create a Git branch at `HEAD` or the chosen `--revision`. Use `--branch feature/login` for a local branch that is free to check out. Parcela never resets an existing branch. The two branch options are Git-only.

Git repositories get a detached worktree at `HEAD` by default. jj repositories get a named workspace based on `@`, including the changes jj snapshots from the source checkout. `--revision` chooses another revision. jj takes precedence in colocated repositories; a jj failure never falls back to Git. Other VCS backends are unsupported.

The default directory is a sibling named `<repository>-<NAME>`, or `<repository>-<NAME>` in [`worktrees.directory`](#config), which is created if missing. `--directory` chooses a new directory whose parent already exists. Existing directories, workspace names, and registered environment names are refused. Git checkout hooks are disabled. Ignored files are not copied; files already committed to Git or tracked by jj follow that VCS's rules.

`--from` restores a data snapshot before the first start. It does not restore source history, secrets, setup markers, or running processes. JSON includes `checkout` with the path, VCS, revision and optional Git branch, `workspace` with the environment ID, and `state`. Without `--up` the state is `stopped`. With `--up`, one response includes `session`, `live` and the ready state. A failed start leaves the checkout registered for inspection. A creation failure retains any checkout already created and names it in the error.

## snapshot

```text
parcela snapshot NAME
```

Saves the selected environment's [declared data](/docs/configuration#data) under `<state>/snapshots/<project>/<NAME>`. The environment must be stopped with no owner, restart, or task operation holding its locks. Each SQLite database uses SQLite's backup API, including committed WAL contents. Snapshot names are immutable. There is no automatic seeding, retention limit, or snapshot deletion command.

## restore

```text
parcela restore NAME
```

Restores a snapshot into a fresh registered environment whose data directory does not exist. Existing data is never replaced, including an empty data directory. Project and data declarations must match. Files are staged and checksummed before publication, and a failed restore publishes no partial data. Snapshot and restore require macOS or Linux with atomic no-replacement directory rename support.

Restore does not start services or mark setup complete. The next `up` runs the normal setup and prestart hooks. Those commands must preserve restored data. Seed and external database export/import commands remain explicitly configured [tasks](#task).

## sharing

```text
parcela sharing [--name NAME | --primary] [--lan] [--lan-ip IP] [--tailscale] [--domain DOMAIN ...] [--domain-port N] [--no-share]
```

Preview the sharing choices for a **new** [up](#up) in this checkout. Pass the sharing flags you intend to use. The preview reads the manifest and account settings. It runs no project commands, starts no proxy, writes no state and sends no telemetry. It checks the requested settings without testing network interfaces, publisher availability, DNS or connectivity. Use [status](#status) for a live run.

JSON includes `role` (primary or preview), `pair_domains`, `tailscale_socket`, `http` (whether the project has HTTP services), `no_share`, `domains`, `domain_port`, `service` (the assigned Tailscale Service), `lan`, `lan_ip`, `lan_alias`, `lan_relay`, `tailscale` and `sources`. The `domain_urls` map lists the planned HTTPS URLs for each service. They are available only after a successful start and network setup. Each entry in `sources` names the flag, environment variable, account setting or default behind that choice. The domain port and LAN address are null when unused. With LAN enabled, a null address means detection happens at startup.

Use `parcela sharing --name review` to check preview defaults before registration. A registered checkout uses its saved role. A plain [restart](#restart) of a live environment preserves its existing sharing choices. Check `parcela status --current` for those URLs.

A domain flag replaces the whole list from `PARCELA_DOMAIN`, which in turn replaces `sharing.domains`. With a [Service binding](/docs/shared-machines#use-a-tailscale-service), only the assigned suffix is allowed. The binding fixes the TLS port and excludes `--domain-port`. For an HTTP bridge, the port is chosen separately from `--domain-port`, `PARCELA_DOMAIN_PORT`, `sharing.domain_port` or 1480, in that order. Positive flags and environment variables together select the complete set of transports. For example, `--lan` alone skips a saved domain. On a new run, a port alone selects only eligible saved domains. On an active restart, it can move an existing domain listener and cannot add a domain. A false environment value leaves an enabled account default in place. A saved `sharing.lan_ip` selects the address only when LAN is enabled. The flag `--lan-ip` also turns LAN on.

Use `--no-share` on its own to disable all three for one run. Combining it with explicit sharing options is an error. A worker-only project ignores account sharing defaults and rejects explicit requests to share. See the [preview examples](/docs/worktrees#preview-sharing).

## bookmark

```sh
parcela bookmark shop.alice.example.com
```

Sign in to the machine that runs the project, using SSH with an interactive terminal if needed. Enter only the hostname from the [shared bookmark](/docs/shared-machines#reopen-a-stopped-shared-bookmark). Check the account, checkout, worktree ID, shared hosts and browser approval setting. Type the displayed code within 60 seconds to start this checkout in the background. Press Enter to cancel. JSON output and noninteractive sessions only show the plan.

Parcela verifies the last stopped run, registration and settings again before startup. Use ordinary `up` after changing the launch configuration, using temporary sharing flags or running Compose or a timed preview. As with `up`, review the current checkout first. The worktree can contain edits since the previous run.

## up

```text
parcela up [--detach] [--ttl DURATION] [--setup] [--name NAME | --primary] [--backend-port N] [--lan] [--lan-ip IP] [--tailscale] [--domain DOMAIN ... [--domain-port N]] [--no-share]
```

Registers the checkout on first use and starts the configured services. If HTTP services are configured, it starts the proxy as needed and opens routes after readiness. Without HTTP services, it supervises processes without a proxy or URL. A ready environment is reused. If the owner process died but services survived, `up` adopts the recorded processes instead of starting duplicates.

| Option | Effect |
| --- | --- |
| `--detach`, `-d` | Returns after readiness and leaves services running. Without it, process output streams in the foreground and Ctrl-C stops the run. |
| `--setup` | Runs `hooks.setup` again. Otherwise setup runs only until its first success per environment. |
| `--name NAME` | Chooses a preview name on first registration. Conflicts with `--primary` and `--workspace`. |
| `--primary` | Gives a checkout the project's main URL if available. Conflicts with `--workspace`. |
| `--backend-port N` | Sets the default HTTP service's backend port. Minimum 1024. Other ports are leased automatically. |
| `--lan` | Shares this run at `.local` names on the LAN, to [paired devices](#devices) only. Also set by `PARCELA_LAN=1`. |
| `--lan-ip IP` | Chooses the LAN IPv4 address and turns on `--lan`. It must belong to a network interface and be private or link-local. |
| `--tailscale` | Shares this run through `tailscale serve`. Also set by `PARCELA_TAILSCALE=1`. Never uses Funnel. |
| `--domain DOMAIN` | Publish each service at `<name>.DOMAIN`. Use a [bound Tailscale Service](/docs/shared-machines#use-a-tailscale-service) or a [loopback HTTP bridge](/docs/shared-machines#route-a-shared-domain). Only the bridge supports multiple domains. Also set by `PARCELA_DOMAIN`, comma-separated. |
| `--domain-port N` | The HTTP bridge port for `--domain`, 1480 by default, minimum 1024. Also set by `PARCELA_DOMAIN_PORT`. |
| `--no-share` | Disables all sharing for this run, including host defaults and environment variables. Use `restart --no-share` for an already shared run. |

`hooks.prestart` runs on every new start after setup. A hook failure, an HTTP service exit, or a nonzero process exit before first readiness stops startup. A non-HTTP process may finish with code 0. If it declares a healthcheck, the check must pass before the process exits.

After readiness, ordinary services are not restarted automatically. Exits are reported. If an HTTP service unexpectedly stops listening for longer than the readiness timeout, `readiness_timeout_seconds` in `parcela.yaml` (60 seconds by default), the environment stops. Sharing publishers have a separate retry policy.

`--backend-port`, `--lan`, `--lan-ip`, `--tailscale` and `--domain` need an HTTP service. [Share with another device](/docs/worktrees#share-with-another-device) covers each kind of sharing.

For an HTTP environment, the first `up` in a terminal may offer system CA trust. It is offered once per CA. `PARCELA_NO_TRUST=1` or [`trust false`](#config) suppresses it. Nonterminal runs never change trust.

### Time limits for previews

`parcela create review --up --no-share --ttl 2h` starts a local preview for up to two hours. You can also use `up --ttl 30m` on a stopped preview. Choose a positive integer followed by `s`, `m`, `h` or `d`. Checkout creation and setup count toward the deadline in `live.expires_at_unix_ms`. Primary environments reject this option.

A whole-environment restart keeps the active deadline. Use `restart --ttl 1h` to set a new one. Timed runs skip login startup. At expiry the proxy withdraws routes and the owner starts normal shutdown. Existing connections and slow hooks can outlive the deadline. If the owner has crashed, check status and run `down` to stop surviving processes. The checkout and data remain. The next fresh start is untimed unless you specify a duration.

## down

```text
parcela down [--all | --all-projects]
parcela stop [--all | --all-projects]
parcela --workspace ENV down --idle 2h
```

Stops the selected environment in reverse dependency order. Once nothing that depends on a service is running, its `stop` command runs, if it has one, then its process group receives SIGTERM, then SIGKILL after 10 seconds if needed. If a `stop` command fails, `down` says so; run it again. Repeated stops are harmless. Source, data, and registered names remain.

`--all` stops this project's environments. `--all-projects` stops environments across projects. Both conflict with `--workspace` and with each other.

## restart

```text
parcela restart SERVICE
parcela restart [--detach] [--ttl DURATION] [--setup] [--backend-port N] [--lan] [--lan-ip IP] [--tailscale] [--domain DOMAIN ... [--domain-port N]] [--no-share]
```

With a service name, `parcela restart web` asks the live owner to replace that process using the current run’s command, environment, ports and sharing settings. It waits for the replacement to pass readiness and leaves sibling processes running. A worker restart keeps HTTP routes published. During an HTTP restart, all of the environment’s HTTP routes pause until every endpoint passes readiness again.

Use this for an ordinary service in a run started with `up`, after initial readiness. Check `processes[].restartable` in `status --current --json`. Services with live dependents, a custom stop command or Compose configuration require a whole-environment restart. Hooks and sharing publishers are excluded. An active task or restart can also block replacement.

In the signed-in dashboard or an approved local app's widget, open **Logs** and select a service. The restart control appears for services that the current owner can replace. Older owners need a full environment restart after upgrading to support that control.

A targeted restart takes no startup or sharing flags. It uses the saved configuration, skips setup and prestart and appends to the existing logs. After selection, success returns `restarted: true`, the service name, replacement PID, environment ID and generation. On failure the command exits 1 and returns `restarted: false` with a diagnostic. A timeout can leave the replacement running. Check status and logs before retrying. If every process exits, start the environment again with `up`.

Without a service name, Parcela checks the replacement configuration, tool environment and port availability before stopping the old run. A failed `env.command` leaves the old run in place. New URL reservations, hooks and the actual service start happen after shutdown and can still fail. Options match `up`. A plain restart of an active run preserves its sharing choices, including a local-only run. A stricter domain approval setting takes effect on restart. To remove the approval requirement, explicitly select the domain after changing that setting. Pass sharing flags or environment variables to select a new set, or use `--no-share` to withdraw access. `restart` refuses environments started with `run`.

## context

```text
parcela context [--name NAME | --primary]
parcela --workspace ENV context
```

Preview what `up` would use, even before registering a checkout. The plan reads the current manifest and host settings. It reports services, dependencies, check types, declared hooks, tasks and planned local URLs. It omits command text, health paths and environment values. No project commands run, including `env.command`. No services start and no registration, port or name is reserved.

In JSON, `state` is `registered` or `unregistered`. An unregistered checkout has a null `workspace.id` and `runtime_dir`. The keys of `hooks` are configured hook names and their values are dependencies. A declared setup hook may have completed on a previous run.

`minimum_backend_ports` counts HTTP endpoints and declared named ports. Compare it with `backend_range_size` when planning concurrent worktrees. Compose can require additional ports and other processes may occupy some of the range. `named_ports` lists requested names and `ports` contains assignments from the last run. Only startup checks availability. Preview [sharing](#sharing) separately and check a live run with [status](#status).

Use `active_environments` and `environment_limit` to check the [environment budget](#config). A null limit means unlimited. These counts cover all projects in this state directory.

## status

```text
parcela status
parcela status --current
parcela --workspace ENV status
```

With no selection, shows an overview of registered environments across projects, including their state, URL, and source path. The current checkout has a `*` marker and its project appears first. Inside a project, unregistered sibling worktrees also appear as `not started`. The overview works outside a project and never registers or starts environments.

`--current` shows the current checkout's registered URLs, live HTTP health, process state, and named ports. `--workspace ENV` selects that detailed view from any directory. Bare `parcela` keeps the detailed checkout view.

`ls` is an alias for `status`. Overview JSON contains `{runtime_verified, workspaces, unregistered}`. Overview rows have a `current` marker and a `urls` map. Registered rows also include `processes`. Scripts that previously read `.state` from plain `status --json` must use `status --current --json` or select `--workspace ENV`.

For Git worktrees the CLI shows the branch and short commit. The optional `git` object in both detailed and overview JSON has `branch` and `head`. A detached worktree has a null branch. A branch with no commits has a null head. Git details also appear on the authenticated local dashboard and approved local apps. Shared previews omit them.

In detailed JSON, `live.endpoints.<service>.routes[]` reports each requested share. The **Routes** view and `parcela doctor` help [diagnose publication failures](/docs/troubleshooting#another-device-cannot-open-a-shared-url).

| Field | Meaning |
| --- | --- |
| `account_uid`, `authority` | Account that owns the route and the hostname with any explicit port. |
| `transport` | `lan_direct`, `lan_relay`, `serve`, `domain_http` (front proxy) or `domain_tls` (Service). |
| `approval` | `required` for browser pairing or `network` for the network access policy alone. |
| `state`, `reason` | `published` or `unavailable`, with a diagnostic when applicable. A published route can report `renewal_pending` while the previous certificate still works. |
| `reachability` | `unverified`. Test from the other device to verify DNS, access and certificate trust. |

`live.endpoints.<service>.shared_kinds` maps each shared URL to `domain`, `paired_domain`, `lan` or `tailscale`. For a LAN run, `live.lan_published` reports whether the proxy owns the route and listens at the LAN address. For Tailscale, `live.tailscale_published` requires running publishers and loaded Caddy sockets. It does not test remote connectivity. Older running environments may lack these fields until restarted.

| Environment state | Meaning |
| --- | --- |
| `ready` | The configured processes have started, hooks have completed, and explicit readiness checks pass. |
| `starting` | Startup is in progress. |
| `unhealthy` | A live health check fails. |
| `stopping` | Shutdown is in progress. |
| `stopped` | The environment is stopped. |
| `interrupted` | The owner exited unexpectedly or shutdown is incomplete. Check the diagnostic. Retry a failed stop with `parcela down` before taking a snapshot. |
| `unknown` | The supervisor cannot be contacted reliably. |

Process states are `pending`, `running`, `stopping`, `restarting`, `completed`, `exited`, and `skipped`. `completed` means exit code 0. `skipped` means a dependency stopped before the process could start. The JSON response includes a `diagnostic` field for failures.

For an interrupted run, `status --json` includes a `recovery` recommendation. Status checks never execute startup or shutdown commands. Any action verifies ownership again.

| Dashboard | Recovery | What to do |
| --- | --- | --- |
| Exited | `exited` | All recorded processes exited and no stop commands are due. Start again or choose **Finish stopping** to release the reservation. |
| Disconnected | `adopt` | Services survived the supervisor. **Resume** runs `up` to reconnect to them. If they exit first, it can start a fresh run. |
| Cleanup needed | `finish_stop` | Choose **Finish stopping** or run `parcela down`. This can run outstanding project stop commands. |
| Check ownership | `inspect` | Check the owner log and run `parcela status` in the checkout before making changes. |

A missed status reply alone shows **checking**. Parcela retries automatically. The dashboard withholds start and stop actions while ownership is uncertain.

### Release a reservation after a reboot

If the owner lock was replaced, ordinary recovery refuses to take control. For an unshared run that was ready before reboot, `parcela status` may offer a command like this one.

```sh
parcela -w WORKSPACE_UUID down --release-stale RUN
```

Use the exact workspace ID and run number from the diagnostic after checking which worktree they refer to. Parcela verifies the evidence again and releases only the run slot and port reservations. It keeps the registration, checkout, data and owner record. It sends no signals and runs no project commands. Run `parcela up` separately when you want to start again.

If the command is absent, check the owner log. Never remove a lock or socket to force recovery.

### Review idle previews

```sh
parcela status --idle 2h
parcela -w billing down --idle 2h
```

Use minutes (`30m`), hours (`2h`) or days (`1d`). The first command lists candidates and skipped runs across this account. It stops nothing. Check with anyone using the preview before choosing one. The second command requires an explicit environment, checks again and stops only the selected run. It keeps names, source and data. Bulk stops cannot use `--idle`.

The age starts when the run becomes ready. Local widget script loads, `open`, `browse`, service replacements and completed tasks count as activity. Open tabs, API traffic, direct backend access and pages blocking the widget can go unnoticed. Parcela records a timestamp, without recording page URLs or visitor identities for this check.

Only ready, private HTTP previews with the widget enabled qualify. Parcela skips primary and shared runs, missing checkouts, unknown activity, active tasks or restarts, workers, Compose, custom stop commands and `parcela run`. There is no background shutdown timer.

## wait

```text
parcela wait [--timeout SECONDS]
parcela --workspace ENV wait --timeout 30 --json
```

Wait for an existing run to report `ready`. Use this after another terminal or agent has started the checkout. Both `up --detach` and `create --up` already wait during startup.

The deadline defaults to 60 seconds and accepts 1 through 86400 seconds. It starts after selecting the registered environment and includes time in hooks. `wait` never starts or stops the environment. It retries while the run is starting, unhealthy or temporarily unreachable. Health checks use the same [cached results as status](/docs/architecture#proxy-and-route-leases).

| Exit | Result |
| --- | --- |
| `0` | The selected run reported ready. |
| `1` | The run stopped, is stopping, was interrupted or was replaced by another run. Selection errors also exit 1. |
| `124` | The deadline elapsed. The run can still become ready. |

After selection, JSON reports `ready`, `timed_out`, `state`, `workspace`, `url`, `live`, `processes` and `diagnostic`. On failure, check the diagnostic for a command to inspect the affected service. A replacement run reports `state: "replaced"` and requires a new wait.

## ui

```text
parcela ui
```

Starts the [server](#server) if needed and prints a private, one-use dashboard sign-in link. Open it in your browser within five minutes. JSON output is `{url}`. Each call replaces the previous unused link. The command opens no browser. Keep the link private, including the fragment after `#`. The default dashboard address after signing in is `https://parcela-dashboard.localhost:1443`.

A session lasts up to 12 hours and ends when the proxy restarts. Local apps need separate approval. Choose **Allow access** in the app, then confirm its hostname on the dashboard. This lets scripts on that origin use its project controls. See [Shared machines](/docs/shared-machines#decide-who-can-use-the-dashboard).

### Dashboard views

| View | What you can do |
| --- | --- |
| **Environments** | Search worktrees, branches, services, hosts and backend ports with `/`. Expand a row to see URLs, processes, logs and expiry. Start, stop or restart the selected environment. |
| **Routes** | Find ready HTTP services by hostname or port. Filter by **Shared** or **Local only**, then open or copy a link. A service can be ready while its siblings are still starting. |
| **Projects** | Compare ready and shared counts. Choose **New worktree** to review a Git worktree or jj workspace before creating it. The new checkout starts stopped. |
| **Pull requests** | Refresh the [GitHub inbox](/docs/worktrees#reviewing-an-agents-pull-request) and inspect eligible PRs. |
| **Browser access** | [Approve, deny or revoke access](#devices) to shared LAN and protected domain URLs. |
| **Settings** | Change the widget, usage reporting, update checks or the limit on simultaneous environments. Network access, trust and trusted paths stay in the [CLI](#config). |

**Environments** refreshes every two seconds. Select a count to filter the current search. **Issues** includes failed actions, unhealthy services and runs that need investigation. **Inactive** includes stopped, never started and fully exited runs. Use **Missing checkout** to find registrations whose source directories are gone. A star pins a row in this browser.

On phones, open **Menu** to switch views and **Filters** to change project, state or sort order. **Theme** sets the appearance for this browser, including logs and worktree creation.

Saving **Settings** rewrites the account YAML and removes comments. Managed files may be read-only. If the file changed, choose **Reset** to reload it. Lowering the environment limit leaves running processes alone.

When a registered `.localhost` app is stopped, open a [saved URL](/docs/worktrees#start-a-worktree-from-a-bookmark) and choose **Open in dashboard** to start it. If the app already has permission, you can also start it directly. The original tab reloads when the app is ready. Visiting a URL alone never starts the worktree.

### App widget

Parcela adds the debug menu to top-level page loads on `.localhost`, domain and LAN names. `parcela config set badge false` turns that off. Everything else, including assets, API calls, frames and `curl`, reaches the app unchanged. See [The badge on app pages](/docs/architecture#the-badge-on-app-pages) for what a tagged response changes.

A CSP that allows neither same-origin scripts nor a nonce blocks the menu; Parcela never relaxes it. One that blocks same-origin images shows the word `parcela` in place of the icon. One that blocks same-origin `fetch` leaves the badge without data. An app that compresses even when asked not to passes through without the badge. If the extra script upsets a framework's hydration, turn the badge off.

With `badge` off, a local `.localhost` app can still include this script from its own host.

<code>&lt;script defer src="/_parcela/widget.js"&gt;&lt;/script&gt;</code>

Every `.localhost` app host answers `/_parcela/` for its own environment, so the script loads from the app's own origin. LAN names pass `/_parcela/` to the app like any other path, except `/_parcela/certificate` and `/_parcela/ca.crt` (see [`devices`](#devices)) and, while `badge` is on, the menu's `/_parcela/widget.js`, `/_parcela/badge.png` and `/_parcela/lan`.

On a domain name the menu is read-only, since other people may reach that name. It shows this environment's state and links to the project's other running environments, with no actions, logs or opened files. With `badge` off, a domain name passes `/_parcela/` to the app.

On a LAN name only an approved device gets the menu, and its paths sit behind the same device gate as the app. It shows that environment's name and state and a Certificate section: a button that downloads `/_parcela/ca.crt` and a link to `/_parcela/certificate`. It has no actions, logs, opened files, links to other environments or to the dashboard, and its script does not know the dashboard's address.

A Parcela icon sits in the page's top-right corner. Drag it to any edge of the window, or focus it and press the arrow keys; each host remembers its place per browser. On a `.localhost` name it shows a count of new items your app opened and opens a panel with two tabs:

- **Environments** puts the current worktree first. Filter by name, project or state. Use a service link to open a specific app in a new tab. The grid button opens the local dashboard for all projects.
- **Logs** follows a process in the chosen environment. Filter lines, change process or wrap long lines. A dashboard health failure links to the affected process’s logs.

On an approved `.localhost` app, expand **Addresses** on the current worktree to see the local and shared URLs for the service. **Copy** copies one base URL. An unavailable publisher or failed domain listener has no copy button. The menu shows what Parcela has published. It cannot check connectivity from another device.

**Compare** opens the matching service in another worktree in a new tab. It keeps the path and leaves out the query, fragment, opener and referrer.

Use the left and right arrow keys on the tabs to switch views. Escape closes the menu and returns focus to the badge. When a search has text, Escape clears it first.

Choose another running worktree’s name to keep your path, query string and fragment in the same tab. Parcela targets the same service when available and otherwise uses that worktree’s default URL. The menu stays open. Approve controls separately on each app origin.

**New worktree** opens the local dashboard for review. For Git, choose a detached checkout, a new branch or an existing local branch. Check the source, new directory and revision before you confirm. Creation leaves services stopped. Use **Start** in the menu to run the new environment. Starting a discovered checkout registers it first. Start, Restart and Stop run in the background. The proxy ignores its own sharing environment variables and applies your [saved settings](#config). Check `parcela sharing` first or use `parcela up --no-share` in a terminal to keep a run local.

When a process asks a browser to open something, such as a mail preview (see [browse](#browse)), it appears in **Opened by your app** above the environments, only while there is something to show. Remove items one by one or clear them all; removal is kept per browser.

The expand button grows the panel to nearly the whole window, and the open button shows the same menu as a full page at `/_parcela/` in a new tab.

Escape, the close button or a click outside closes the panel. Local actions require an authorized session and a same-origin request with `X-Parcela-Action`. Only the dashboard can manage all projects.

## browse

```text
parcela browse TARGET...
```

Offers http(s) URLs, `file://` URLs or absolute file paths to the browsers showing this environment. Processes get it as `BROWSER`, through a shim at `bin/browser` in the runtime directory, so a mail preview, an OAuth helper or a `rails` command that opens a browser reaches the person instead of the machine running the server. It only runs inside an environment and starts nothing.

Each `.localhost` page running the debug menu script shows a toast with an **Open** link for requests made from 15 seconds before the page loaded onward, once per tab. A URL on the environment's own host becomes a path, so it opens on the name the browser is using. A file opens at `/_parcela/files/ID/NAME`; page assets beside it (HTML, CSS, images, icons and fonts, but never dotfiles) resolve too, so relative links work. Opened files are served with a sandbox policy and never run scripts on the app's origin. Parcela keeps the last 20 requests per environment.

What the environment opened, such as mail previews with sign-in links, is offered only on `.localhost` names. LAN, domain and Tailscale names do not serve `/_parcela/`.

## logs

```text
parcela logs [SERVICE] [--tail N] [--follow]
```

Prints output from the latest run's services, workers, and hooks. Without a name, lines carry process-name prefixes. `--tail` defaults to 100 lines per process and accepts 1 through 10000. `--follow`, or `-f`, streams until interrupted or the environment stops.

Logs remain after shutdown until the next start. Files are under `log/processes/<name>.log` in the runtime directory, with one rotated `<name>.log.1` after 16 MB. Detached owner output is in `log/owner.log`.

## url

```text
parcela url [SERVICE]
```

Prints the default service's URL or the named HTTP service's URL. Registered URLs remain available while stopped. Environments without HTTP services have no URL, so `url` and `open` return an error.

## open

```text
parcela open [SERVICE]
```

Opens the default service's URL, or the named service's, in the browser set in `$BROWSER`, or the system's default browser. Refuses a stopped environment.

## doctor

```text
parcela doctor
```

Reports the CLI version, installation method and executable path. Compare them with the running proxy version before switching builds. Checks Caddy, `lsof`, `ps`, configuration, the state directory, and the proxy without changing them. Each failure includes a fix. Exit code 1 means at least one check failed. Watcher-only projects skip Caddy and `lsof`, but check compatibility with any live shared proxy. HTTP protocol differences are warnings, as for `up`; watcher-only starts refuse an incompatible proxy. Browser trust and application readiness are not checked.

It also lists problems from the last day's logs, without failing on them: errors from the proxy's log and what each environment's supervisor reported, such as a process that exited, with how often each happened and the log to read.

It also notes runtime directories that no registered environment owns, with their total size, and points at [`rm --orphans`](#rm).

JSON has the shape `{ready, checks: [{name, ok, detail, fix}], notes, orphaned_data: {directories, bytes}, recent_problems: [{source, detail, count, log}]}`. `orphaned_data` is `null` when the registry cannot be read.

## rm

```text
parcela rm [--dry-run] [--prune] [--data]
parcela rm --orphans [--data]
```

Use `parcela rm --dry-run` to inspect the names, retained source, runtime directory and any teardown or Compose cleanup before making changes. Combine with `--data` to preview which directory would be deleted or with `--prune` to inspect missing checkouts. JSON separates `planned` and `skipped`. A running selection gives exit code 1. The preview runs no project commands and cannot predict hook effects or later lock conflicts. It excludes `--orphans`.

For Git worktrees, `planned[].git` reports `state: "checked"`, the number of changed tracked paths (`changed`), untracked paths (`untracked`) and commits ahead of the local upstream ref (`ahead`). Staged and unstaged edits to the same path count once. Renames count as two paths. The review covers the whole worktree and excludes ignored files and submodules. It never fetches.

When Git cannot compare the branch, `ahead` is null and `reason` explains why. A missing checkout, configured Git clean or process filters, or a failed or oversized scan gives `state: "unknown"`. Each Git command gets two seconds and 512,000 bytes of output. A matching jj or non-Git checkout has `git: null`.

Forgets a stopped environment and releases names and ports. Refuses a running environment. A configured `hooks.teardown` runs first. If a different project replaced the checkout, Parcela skips its teardown and Compose commands. Then, for a `compose` service, Parcela removes the environment's containers and network and lists the volumes it keeps. If either fails, registration remains. Parcela itself retains source and, without `--data`, the runtime directory.

`--prune` applies to stopped environments whose checkout directory no longer exists. It conflicts with `--workspace`.

`--data` also deletes each forgotten environment's runtime directory, `PARCELA_RUNTIME_DIR`, with its `data`, logs and cache. It deletes only after the registration is gone, so a running environment's directory is never touched, and it refuses a directory that is not a private directory you own or that a process still holds. If the deletion fails, the environment stays forgotten, the directory is reported as kept, and the exit code is 1. JSON reports `deleted: {runtime_dir, bytes}` for each, or `null` when there was no directory.

`--orphans` lists the runtime directories that no registered environment owns, such as those a plain `rm` kept, with their size, last modification, and the name and checkout of their last run when known. It changes nothing. With `--data`, it deletes them. It considers only directories directly under `environments/` that are named by an environment ID, never follows symlinks, and refuses when the registry cannot be read, since ownership cannot then be proved. JSON has the shape `{environments_dir, orphans: [{id, path, bytes, modified, project, role, name, source}], bytes}`, or `{environments_dir, deleted, failed, bytes}` with `--data`; `modified` is in seconds since the epoch. `--orphans` conflicts with `--prune` and `--workspace`.

## task

```text
parcela task NAME [-- ARGS...]
```

Runs a [configured task](/docs/configuration#tasks) with the environment's variables. Register the checkout with `register`, `create` or `up` first. Tasks work while the environment is stopped.

Only a command list accepts arguments after `--`. For example, with `command: [bin/rails, test]`, run `parcela task test -- test/models`. A shell command string rejects extra arguments before running. The task's output and exit status pass through. A timeout exits 124.

## run

```text
parcela run [--name NAME | --primary] [--backend-port N] -- COMMAND...
```

Runs a foreground command as the project's HTTP service. Requires a `parcela.yaml` with exactly one HTTP service. Only the command runs: no other services and no hooks. Sharing flags are not accepted, and `restart` refuses a run started this way. The command must listen on `127.0.0.1:$PORT`.

Arguments execute without a shell. Shell expansion requires an explicit shell, for example:

```sh
parcela run -- sh -c 'exec python3 -m http.server "$PORT" --bind 127.0.0.1'
```

## server

```text
parcela server [status]
parcela server inbox
parcela server reviews --config FILE
parcela server start [--port N]
parcela server stop
parcela server restart [--port N]
parcela server run [--port N]
parcela server refresh
```

The experimental `server reviews` command starts an independent Linux x86-64 [team viewer](/docs/shared-machines#who-runs-a-pull-request-review). Its private socket requires separate ingress and GitHub App login.

One background server runs the dashboard and supervises Caddy for all environments in this account’s state directory. `parcela ui` and `parcela up` with HTTP services start it on demand. Watcher-only environments need no server. See [Shared machines](/docs/shared-machines) for installation and routing across accounts.

`parcela server` alone reads status without starting or refreshing anything. Status shows the account UID, state directory and, when running, the dashboard address. Only `parcela ui` issues a sign-in link. Older scripts can still use `parcela proxy` as an alias.

| Subcommand | Effect |
| --- | --- |
| `start` | Starts the proxy. `--port` chooses and saves its port. An occupied port causes an error naming its owner. A `--port` other than the host's `proxy.port`, or any move while the relay is installed, is refused. |
| `stop` | Stops routing for this account and prevents automatic recovery. App processes keep running. |
| `restart` | Replaces the proxy, including after an upgrade. Briefly interrupts URLs. Takes `--port` like `start`. |
| `run` | Runs in the foreground for diagnostics. Use the normal background server for ongoing work. A CLI restart or upgrade can replace the foreground process. |
| `refresh` | Updates a running server to the current build if needed. Leaves a stopped server alone. |
| `inbox` | On Linux, fetch up to 20 recently updated open PRs once with the [GitHub App](/docs/worktrees#list-pull-requests-with-a-github-app) configured in `github.inbox_file`. Always uses the App, even when the dashboard has a reviewer token. |
| `status` | Shows the port, PIDs, version and log path. Exits 1 if stopped or unhealthy. |

The port is the host's [`proxy.port`](#config), else the port saved by `server start --port`, else `PARCELA_HTTPS_PORT`, else 1443. Port 443 omits the port from URLs and requires permission to bind it; [`relay`](#relay) is the usual way to get URLs without a port. The proxy redirects plain HTTP on its listener to HTTPS.

### Which port wins?

Use `parcela doctor` to see the source behind the HTTPS port. The following examples describe separate setups. Use your own free ports.

| Setup | What to check |
| --- | --- |
| Account setting | If `parcela config get proxy.port` prints 2443, that setting takes priority over saved state and the environment. |
| Saved state | With the account setting unset, a port saved by `parcela server start --port 3443` wins. Even `PARCELA_HTTPS_PORT=4443 parcela server status` reports 3443. The saved port belongs to that state directory. |
| Fresh state | Without either setting, `PARCELA_HTTPS_PORT=4443 parcela server status` reports 4443. Without the variable it reports 1443. A stopped proxy reports its planned port and exits 1. |
| Relay | Run `parcela relay status`. If installed, the relay can forward 443 to the proxy on 2443. The browser URL omits the port. Compare the relay's `target` with this account's `proxy_port` before moving the proxy. |
| Domain sharing | Run `parcela sharing --domain dev.example.com --domain-port 1481`. A separate front proxy would forward requests to plain HTTP on `127.0.0.1:1481`. The local HTTPS port stays the same. |

`parcela config unset proxy.port` resets the saved port to the current environment default or 1443. It does not restore a previous saved port. For two accounts, see [Shared machines](/docs/shared-machines#route-a-shared-domain).

## devices

```text
parcela devices [list | approve ID | deny ID | revoke ID | revoke --all]
```

Manages browser approvals for LAN shares and [paired domains](/docs/shared-machines#choose-who-can-open-the-app). A browser that opens a protected name without approval gets a page saying it waits for approval on this machine, with its device id, and Parcela lists it as pending. The waiting page checks every three seconds and opens the app on approval. Denial or expiry ends polling. With scripts off, reload manually. Pending requests expire after 15 minutes, including requests from earlier versions. Requests that are not page loads, such as images or `fetch`, get a plain `403` and ask for nothing.

| Subcommand | Effect |
| --- | --- |
| `list` | The default. Lists pending and paired devices with their id, host, address and browser. JSON is `{devices}`, each with `id`, `standing` (`pending` or `approved`), `host`, `address`, `user_agent`, `scope`, `lan_scope`, `requested_at_unix_ms`, `pending_until_unix_ms`, `expires_at_unix_ms` and `decided_at_unix_ms`. |
| `approve ID` | Lets the browser open the requested host. |
| `deny ID` | Declines this pending request. The browser can ask again by reloading. |
| `revoke ID` | Forgets the device, pending or approved. Its next page load asks again. |
| `revoke --all` | Forgets every device. |

The dashboard at `parcela-dashboard.localhost` shows the same list under **Browser access**. Compare the displayed code and hostname with the waiting browser. Choose **Approve** or **Deny** for a pending request and **Revoke** for an approved browser. Only the dashboard's own name decides, with the same same-origin rule as its other actions. LAN names never reach the dashboard, so a device cannot approve itself.

A paired domain uses a separate `__Host-parcela_device` cookie for each host. Parcela checks it against the current run and expires it after 12 hours. Restarting the environment or revoking approval ends access on the next request. The front proxy supplies the certificate for an HTTP bridge. With a Tailscale Service, the account’s Caddy supplies it.

LAN approval matches the browser, `.local` hostname, environment, service and delivery method (direct or relay). It survives a restart with the same scope. Pair again after switching delivery methods or upgrading from hostname-only grants. Approve `shop.local` and `api-shop.local` separately. The cookie, `parcela_device`, is `Secure`, `HttpOnly` and `SameSite=Lax`, lasts 400 days, and never reaches the app. Parcela stores a SHA-256 hash of its token in `proxy/devices.json` in the state directory. At most 20 requests stay pending; older ones make room, so 20 page loads without a cookie can push out a real request. Approve the id the device's page shows, and if it is no longer listed, reload the page there to ask again. Revoking a device stops its next request, but a WebSocket it already opened stays open until either side closes it.

The LAN waiting page offers the root certificate as a one-tap download and links to `/_parcela/certificate`, which every `.local` name serves before pairing: the certificate's SHA-256 fingerprint, which should match `parcela trust --fingerprint` on this machine, and install steps for iPhone, Android and desktop browsers. `/_parcela/ca.crt` downloads the certificate in DER as `application/x-x509-ca-cert`; the private key is never served. Both are HTTPS only: plain `http://` on the LAN is redirected to HTTPS before any route, so the first visit shows the browser's warning. Read [what trusting the certificate authority allows](/docs/faq#what-does-trusting-the-certificate-authority-allow) first. Certificate trust on a phone is not verified working yet: after the root was installed on an iPhone, Brave on iOS still showed the `.local` page as not trusted. The cause has not been investigated.

An approved device is as trusted as this machine. Its requests reach the app as loopback requests: Caddy removes `X-Forwarded-For`, `Forwarded`, `X-Real-IP` and similar headers that would name the device, whether Caddy added them or the device sent them, and keeps `X-Forwarded-Proto` and `X-Forwarded-Host`, so the app still sees HTTPS on the `.local` name. Tools that answer only local requests, such as Rails' web-console, should therefore answer an approved device; that has not been tested. Approve only devices you would let use this computer. Apps need no change and learn nothing about pairing. Unapproved devices never reach the app. Tailscale Serve and ordinary domain links bypass this gate. Enable `sharing.pair_domains` for browser approval on domain links.

Verified live through the [LAN redirect](#relay) on port 443: an iPhone (Brave on iOS) got the waiting page, was approved here and reached the app, and another host on the LAN got the waiting page.

## relay

```text
parcela relay [status | install [--lan [--interface NAME]] | uninstall]
parcela relay install --shared-lan FILE
parcela relay uninstall --shared-lan
```

The optional relay makes local URLs work without a port. Only `parcela relay install` sets it up. The system service forwards loopback port 443, and port 80 when free, to one user’s proxy. That proxy still runs Caddy as the user and handles TLS. Use `parcela relay` to check whether it is installed.

| Subcommand | Effect |
| --- | --- |
| `status` | Shows whether the relay is installed, whether it takes port 80, and the port it forwards to, as installed. JSON adds `proxy_port`, this state directory's proxy port, and `lan`, the installed LAN redirect's `interface`, `target` port and `http`, read from its rules file, or `null`. |
| `install` | Installs the relay after a password prompt. Refuses an occupied 443. On macOS it is a launchd daemon running `nc`; on Linux, systemd socket units running `systemd-socket-proxyd`. |
| `install --shared-lan FILE` | Install the optional Linux [shared LAN relay](/docs/shared-machines#share-on-the-lan). |
| `uninstall --shared-lan` | Remove the shared LAN relay independently of the loopback relay. |
| `install --lan` | Installs the LAN redirect instead, after a password prompt. macOS only. `--interface` picks the interface; the default holds the detected LAN address. |
| `uninstall` | Removes the relay and the LAN redirect. |

Use the account and proxy port that installed the loopback relay to change or remove it. If the port changed, restore its original setting first. On Linux, uninstall also works when only HTTPS was installed because another listener held port 80. Restart running environments after either change so their URLs update.

The LAN redirect sends ports 443 and 80 on one interface's address to the proxy's port on that same address. Caddy listens there only while a run is shared with `--lan`, and only for that run's `.local` names, so it never reaches loopback-only environments. It is a pf anchor, `com.apple/parcela`, loaded at boot by a launchd daemon that also turns pf on; `/etc/pf.conf` is not edited. The rules are plain `rdr`, so your own pf filter rules still apply. On this Mac itself the port-less `.local` URL does not connect: pf does not redirect the machine's own connections to its LAN address. Use `<name>.localhost` there, or `<name>.local:<proxy port>`. On Linux, use the [shared LAN relay](/docs/shared-machines#share-on-the-lan) for port 443 or keep the explicit port. pf checks the rules before the password prompt; if a later step fails, the install removes what it put in place and shows pf's error. It refuses when something already answers on port 443 at that address and skips port 80 when something answers there. Shared `.local` URLs drop the port only while the redirect targets this proxy's port on the interface that holds the run's LAN address. Uninstalling flushes the anchor but leaves pf on until the next boot. Verified live from an iPhone and from another host on the LAN, through port 443.

## autostart

```text
parcela autostart [status | enable | disable]
```

Starts again, at login, the environments that were running when the machine went down. Environments stopped with `down` stay stopped, as do checkouts that no longer exist. Off by default. Without a subcommand, shows whether it is on and how many environments it would start.

| Subcommand | Effect |
| --- | --- |
| `status` | Shows whether autostart is on. |
| `enable` | Installs a per-user service that runs once at login: a LaunchAgent on macOS, a systemd user unit on Linux. No password prompt. It keeps the current `PATH` and `PARCELA_CONFIG`; set [`env.command`](#tool-versions) so a project's tool versions come from its checkout instead. |
| `disable` | Removes the service. |

Login restores each eligible environment with its previous sharing settings. It redetects the LAN address and ignores newly added sharing defaults. Timed previews stay stopped. Login skips shared previews unless `sharing.previews` is on. A changed pairing policy or personal Tailscale node also blocks restoration. Recovery also refuses to restore those routes. Restart explicitly with the desired sharing settings. Output goes to `autostart.log` in the state directory. On a Linux machine nobody logs in to, run `loginctl enable-linger` so user services start at boot.

## trust

```text
parcela trust [--print | --export | --fingerprint | --remove]
```

Adds Caddy's local CA to the system trust store using `caddy trust`, starting the proxy first if needed. Prints the certificate's path and the undo command before the system password prompt. Requires a terminal. All projects use the same CA.

| Flag | Effect |
| --- | --- |
| `--print` | Prints the certificate path. Changes nothing. |
| `--export` | Prints the certificate itself, to install on a phone or another computer that opens `.local` URLs: `parcela trust --export > parcela-ca.crt`. Changes nothing. |
| `--fingerprint` | Prints the certificate's SHA-256 fingerprint as colon-separated hex, to compare with the one a phone shows at `/_parcela/certificate`. Changes nothing. |
| `--remove` | Removes the CA from the system trust store with `caddy untrust`, behind the system password prompt. Requires a terminal. |

`--print`, `--export` and `--fingerprint` fail until the proxy has started once and created the CA. [Clients and certificates](/docs/faq#clients-and-certificates) covers programs with their own CA list.

## upgrade

```text
parcela upgrade [--nightly]
```

**Upgrading to 0.14 from an older release?** Follow the [migration steps](/docs/faq#upgrade-parcela) before accepting an update. Stop older HTTP environments first.

For shell-installer installations, downloads and runs the installer. Installs the latest release, or with `--nightly` the newest build of `main`. A successful installation refreshes an older running proxy on its existing port. On compatible upgrades, app processes keep running while the server reloads their routes. URLs briefly disconnect. A deliberately stopped proxy stays stopped, and an older CLI never replaces a newer proxy.

Bare `parcela`, `up`, `restart`, `run`, `status`, `ls`, `logs`, `url`, `open` and `ui` check for a stable release at most once a day when stdin, stdout and stderr are all terminals. Shell-installer installations offer **Update now? [Y/n]**. Accepting installs the release, refreshes the running proxy, and resumes the original command with the new CLI. Declining continues the command and suppresses another prompt for a day. Offline release checks do not block the command.

Other commands, piped commands, `--json` and background owners never check for updates or prompt. Foreground `up`, full `restart`, `run` and `ui` refresh an older running proxy, including with `--json`. Reading status, URLs and logs preserves dashboard sessions. `PARCELA_NO_UPDATE=1` or `parcela config set updates false` disables automatic release checks. It does not disable local proxy maintenance after an update.

For Homebrew or Cargo installations, Parcela shows an update notice, and `upgrade` exits 1 with the matching package-manager command without replacing the installation. After that update, run `parcela server refresh` or let the next `up`, full `restart`, `run` or `ui` refresh an older running proxy. [Shared mise installations](/docs/shared-machines#share-one-cli) and builds outside known installation paths skip automatic release checks.

Two builds of the same version can have different revision suffixes. Switching between them keeps the running proxy. To use another build explicitly, run `parcela server refresh` with that binary. Refreshing the proxy ends dashboard sessions.

## config

```text
parcela config [list | get KEY | set KEY VALUE | add KEY VALUE | remove KEY VALUE | unset KEY | path]
```

Shows or changes this machine's settings. Without a subcommand, or with `list` (alias `ls`), lists every key with its default when unset. `get` exits 1 when the key is unset. `add` and `remove` change one item of a list; `set` replaces a list with comma-separated values. `path` prints the file's path. Booleans accept `true`, `false`, `yes`, `no`, `on`, `off`, `1` and `0`.

| Key | Value |
| --- | --- |
| `sharing.domains` | Shares primary checkouts under each domain in the list, like `--domain`. `--domain` replaces the list for a run. Removing the last one also unsets `sharing.domain_port`. |
| `sharing.previews` | Apply saved sharing defaults to preview checkouts too. Defaults to `false`. Explicit flags and environment requests still work on previews. |
| `sharing.tailscale_socket` | Absolute Unix socket path of an existing [personal daemon](/docs/shared-machines#use-a-dedicated-tailscale-node). Selecting a daemon leaves sharing off. |
| `sharing.pair_domains` | Require [browser approval](/docs/shared-machines#choose-who-can-open-the-app) for every domain share, including explicit domains. Defaults to `false`. Restart affected runs after changes. |
| `sharing.service` | Absolute path to the operator’s [Tailscale Service binding](/docs/shared-machines#use-a-tailscale-service). Selects TLS delivery for one domain. Does not enable sharing. |
| `sharing.lan_alias` | Account name suffix for LAN links, such as `alice` for `shop-alice.local`. |
| `sharing.lan_relay` | Require an enrolled Linux shared LAN relay and matching alias. Defaults to `false`. |
| `sharing.domain_port` | The loopback port for `sharing.domains`, 1480 by default, minimum 1024. Requires `sharing.domains`. |
| `sharing.lan` | `true` shares primary checkouts at `.local` names, like `--lan`. |
| `sharing.lan_ip` | The LAN address when LAN sharing is on, like `--lan-ip`. It does not turn LAN sharing on. |
| `sharing.tailscale` | `true` shares primary checkouts through `tailscale serve`, like `--tailscale`. Never uses Funnel. |
| `telemetry` | `false` turns off anonymous usage data, like `parcela telemetry disable`. |
| `updates` | `false` turns off release checks, like `PARCELA_NO_UPDATE=1`. |
| `github.repository` | Pin one [GitHub inbox](/docs/worktrees#reviewing-an-agents-pull-request) to `OWNER/REPO#NUMERIC_ID`. Unset to disable it. |
| `github.reviewers` | Comma-separated numeric IDs allowed to own the configured token. Its owner needs Maintain or Admin access. Any signed-in local dashboard session can request a refresh. |
| `github.token_file` | Absolute path to a [reviewer token file](/docs/worktrees#connect-a-reviewer). Required for personal dashboard VM previews. The [team viewer](/docs/shared-machines#team-review-workflow) uses GitHub sign-in. Takes precedence over the App for dashboard refreshes. |
| `github.inbox_file` | Absolute path to a private [GitHub App JSON file](/docs/worktrees#list-pull-requests-with-a-github-app). Enables `parcela server inbox` and dashboard listing on Linux. May share the file used for checks. |
| `github.checks_file` | Absolute path to a private JSON file configuring an optional [GitHub App check](/docs/worktrees#report-preview-status-on-github). Unset by default. |
| `github.preview_authors` | Comma-separated numeric GitHub author IDs eligible for [offline capture](/docs/worktrees#capture-an-offline-pr-preview). Empty by default. |
| `github.review_image` | Absolute path to the private kernel and initrd directory. Unset by default. Both this and an author list are required for capture. |
| `github.cli` | Absolute path to a trusted GitHub CLI executable if `gh` is outside the standard locations. |
| `worktrees.directory` | Where `create` puts new checkouts, as `<directory>/<repository>-<NAME>`. An absolute path or one under `~/`. |
| `limits.environments` | Maximum simultaneous environments per state directory, a positive integer. Unlimited by default. |
| `ports.backend` | The backend port range, like `30000-30999`, from 1024 up. Default `20000-29999`. |
| `proxy.port` | The proxy's HTTPS port, 1443 by default. Setting or unsetting it moves a running proxy; restart environments to update their URLs. Remove the relay first if it is installed. |
| `proxy.caddy` | The Caddy binary: a name on `PATH`, an absolute path, or a path under `~/`. Default `caddy`. |
| `trust` | `false` stops `up` from offering to trust the CA, for example on a headless machine. `parcela trust` still works. |
| `badge` | `false` stops the proxy adding the debug menu to `.localhost`, domain and LAN pages. Default `true`. A running proxy picks it up on its own. |
| `env.command` | A shell command that prints a JSON object of variables for every service, hook and task, such as `mise env --json` or `direnv export json`. Unset by default. See [below](#tool-versions). |

Set `parcela config set limits.environments 4` to allow four simultaneous runs across projects. Use `parcela config unset limits.environments` to remove the cap. Each environment counts once, including worker-only runs. The number of processes inside it, CPU and memory use remain unrestricted.

A registration uses no slot until startup. Starting, running, stopping and interrupted environments hold slots until fully stopped. Lowering the limit leaves existing runs alone. If a start is refused, check `parcela status` and use `parcela -w ENV down` on a run you intend to stop. A restart checks capacity before stopping the old run and holds its slot until the replacement starts or the restart fails.

`sharing` applies to `up`, `restart` and the dashboard's actions, in projects with an HTTP service. Flags and `PARCELA_LAN`, `PARCELA_TAILSCALE`, `PARCELA_DOMAIN` and `PARCELA_DOMAIN_PORT` select transports or override their options. `--no-share` turns all of it off for one run. [Share with another device](/docs/worktrees#share-with-another-device) covers each kind.

The file is `$XDG_CONFIG_HOME/parcela/config.yaml`, or `~/.config/parcela/config.yaml`. `PARCELA_CONFIG` names another file. It is YAML, and `set` rewrites it without comments:

```yaml
sharing:
  domains: ["tower.example.com", "tower.example.org"]
  tailscale: true
telemetry: false
worktrees:
  directory: "~/worktrees"
```

### Tool versions

A process inherits the environment of whatever started its environment: your shell for `up`, the proxy for the dashboard's Start and Restart, and the login service for [`autostart`](#autostart). That `PATH` was fixed when the proxy or service started, so it can name a Ruby, Node or Python the checkout has since moved off. Set `env.command` to ask your version manager from the checkout instead:

```sh
parcela config set env.command 'mise env --json'
```

Parcela runs it with `/bin/sh` in the checkout, with the inherited environment, each time an environment starts, a task runs or a takeover owner rebuilds its processes. It has 30 seconds. Its JSON object of strings is added to what processes inherit, so a `PATH` it prints replaces the inherited one; a `null` value keeps the inherited variable. Parcela's own variables and `env` in `parcela.yaml` win over it. When it fails or prints anything else, the start or task fails with its output. A checkout that no longer exists, as for `hooks.teardown` after its directory is gone, skips it. Running environments keep their variables until they restart.

## telemetry

```text
parcela telemetry [status | enable | disable]
```

Shows or changes the saved telemetry preference. Without a subcommand, shows status. Environment overrides and event fields are in [Telemetry](/docs/telemetry).

## skill

```text
parcela skill
parcela --skill
```

Prints the bundled agent instructions as Markdown without reading project or state. [Worktrees and agents](/docs/worktrees#set-up-a-coding-agent) covers installation.

## completion

```text
parcela completion bash|zsh|fish|elvish|powershell
```

Prints a completion script for commands and flags. Load it from your shell's startup file:

```sh
source <(parcela completion zsh)          # ~/.zshrc
source <(parcela completion bash)         # ~/.bashrc
parcela completion fish | source          # ~/.config/fish/config.fish
```
