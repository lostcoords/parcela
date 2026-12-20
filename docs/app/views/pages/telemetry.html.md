# Telemetry

The [published CLI 0.14.x](/docs/released) reports command use and failures by default. To turn it off, run `parcela telemetry disable`. If `parcela --version` includes `-native`, your build has no command telemetry.

## Controls

| Command or setting | Effect |
| --- | --- |
| `parcela telemetry status` | Shows whether reporting is on and, if it's off, why. |
| `parcela telemetry disable` | Saves `telemetry: false` in your [account settings](/docs/released#account-settings). |
| `parcela telemetry enable` | Saves `telemetry: true`. Environment overrides still apply. |
| `DO_NOT_TRACK=1` | Stops reporting for commands that inherit this variable. |
| `PARCELA_TELEMETRY_DISABLED=1` | Has the same effect as `DO_NOT_TRACK=1`. |
| `PARCELA_TELEMETRY_DEBUG=1` | Prints an eligible event to standard error without sending it. |

For these variables, an empty value, `0`, `false` and `no` all count as off. Use `DO_NOT_TRACK=1 parcela status` to turn off reporting for one command.

Your preference in `~/.config/parcela/config.yaml` applies across state directories. For a different location, check `parcela config path`. An unreadable settings file stops reporting. An older preference in the state directory's `telemetry.json` still applies until you save an account preference.

## When it sends an event

With the default settings, the first eligible command in each state directory prints a notice and sends nothing.

```text
Parcela collects anonymous usage data: commands, exit codes and versions, never paths or names.
Turn it off with `parcela telemetry disable` or DO_NOT_TRACK=1. https://parcela.run/docs/telemetry/
```

The CLI records the notice in `telemetry.json`. Choosing `enable` or `disable` marks it as seen too. With reporting on, each eligible command after that sends one event when it finishes. The CLI skips the event if it can't save the notice or ID.

The CLI skips reporting for these commands and options.

- `--help`, `--version` and `parcela telemetry` with any subcommand
- `parcela server` and its `status`, `inbox`, `reviews` and `run` subcommands
- `parcela context`, `parcela wait`, `parcela status --idle`, `parcela sharing` and `parcela bookmark`
- `parcela rm --dry-run`, `parcela init --dry-run` and `parcela init --prompt`

Internal calls and debug builds, including `cargo test`, don't send events.

## What an event contains

While reporting is on, inspect a local event with the GitHub update check turned off.

```sh
PARCELA_NO_UPDATE=1 PARCELA_TELEMETRY_DEBUG=1 parcela status --current
```

For example, a Mac might print this event.

```json
{
  "schema": 1,
  "event": "command",
  "command": "status",
  "flags": ["--current"],
  "exit": 0,
  "duration": "<1s",
  "version": "0.14.0",
  "channel": "stable",
  "os": "macos",
  "arch": "aarch64",
  "install": "install.sh",
  "ci": false,
  "terminal": true,
  "json": false,
  "install_id": "4208b56a-3d78-451f-8c9d-889a2e13a766"
}
```

| Field | Meaning |
| --- | --- |
| `schema`, `event` | The format version `1` and event type `command`. |
| `command` | The command name, such as `up` or `relay install`. It's empty for `parcela` with no command. |
| `flags` | Flag names only. For `--name review` the event includes `--name`. |
| `exit` | The command's exit code. |
| `duration` | Time range of `<1s`, `1-5s`, `5-30s`, `30s-2m` or `>2m`. |
| `version`, `channel` | The CLI version and either `stable` or `nightly`. |
| `os`, `arch` | Operating system and CPU architecture. |
| `install` | How you installed Parcela. Possible values are `install.sh`, `homebrew`, `cargo`, `mise` or `unknown`. |
| `ci` | Whether the CLI detected a continuous integration environment. |
| `terminal` | Whether standard output is a terminal. |
| `json` | Whether you passed `--json`. |
| `install_id` | A random ID saved in `telemetry.json` at the first send attempt. It links events from that state directory. Debug output shows `null` until there's an ID. |

The event excludes paths and the names of projects, environments and services. It contains no URLs, ports, argument values, environment variable values, logs or error messages.

## Where it goes

A background `curl` process posts the event to `https://parcela.run/api/telemetry` with a three-second timeout. The CLI doesn't wait for a response. Blocking that URL doesn't change the command's result.

The [Cloudflare Worker](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/worker.mjs) checks the field names and values. With a PostHog key configured, it forwards valid events to [PostHog Cloud](https://posthog.com) in the US. It uses `install_id` as the identifier, sets the IP field to `null` and disables person profiles and location enrichment. Retention depends on the PostHog plan.

[Release checks and website analytics](/privacy) are independent of CLI telemetry.
