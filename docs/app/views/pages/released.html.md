# Published CLI 0.14.x

Run `parcela --version`. The published CLI uses Caddy on macOS and Linux. If you see `-native` in the version, follow the [native guide](/docs/getting-started).

**Upgrading from 0.13 or earlier?** Stop your HTTP environments [before you install 0.14](#upgrade-parcela).

## Install Parcela

The [installer](https://parcela.run/install.sh) puts Parcela in `~/.local/bin` without `sudo`. It adds Caddy there if it can't find a compatible version.

```sh
curl -fsSL https://parcela.run/install.sh | sh
```

Follow the installer's instructions for your `PATH`. If you use Homebrew, install with `brew install lostcoords/tap/parcela` instead.

## Start an existing app

From the project root, review `parcela.yaml`. Hooks and services run with your account's permissions.

If the file is missing, preview it with `parcela init --dry-run`. Run `parcela init` to write it. If Parcela can't detect a server, supply your app's command with `parcela init --command 'bin/web --host 127.0.0.1 --port $PORT'`.

Check your data settings first. Two checkouts can still write to the same database. Give each one its own database name or use `$PARCELA_DATA_DIR` for files.

```sh
parcela doctor
parcela up --detach --no-share
```

Open the HTTPS address in the output. The first `up` in a terminal offers to trust the local certificate authority (CA) through your system's password prompt. To check the URL without changing trust, use `curl --cacert "$(parcela trust --print)" "$(parcela url)"`.

| To do this | Run |
| --- | --- |
| Check the services and URLs in this checkout | `parcela status --current` |
| Read the last 50 lines from the web service | `parcela logs web --tail 50` |
| Get a private dashboard sign-in link | `parcela ui` |
| Apply changes and keep the app local | `parcela restart --detach --no-share` |
| Stop the checkout and keep its data | `parcela down` |

For a second copy, run `parcela create signup` in a trusted Git or jj project. Review the new checkout before running `parcela -w signup up --detach --no-share`. Stop it with `parcela -w signup down`.

## Project files

For a site with a `public/index.html` file and Python 3, save this as `parcela.yaml` in the project root. Keep private files out of `public`.

```yaml
# yaml-language-server: $schema=https://parcela.run/schema/v1.json
version: 1
project: shop
services:
  web:
    command: python3 -m http.server "$PORT" --bind 127.0.0.1 --directory public
    http:
      healthcheck: /
tasks:
  check:
    command: [test, -f, public/index.html]
```

On `parcela up --detach --no-share`, Parcela assigns `$PORT`. Once `/` returns a 2xx response, Caddy serves the main checkout at `https://shop.localhost:1443` by default. Run `parcela task check` to test for the file, even after `parcela down`.

With the site stopped, try a temporary command with `parcela run`. It requires one HTTP service and skips hooks and other services.

```sh
parcela run -- sh -c 'exec python3 -m http.server "$PORT" --bind 127.0.0.1 --directory public'
```

The [0.14 configuration reference](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/configuration.html.md) covers hooks, Compose and data snapshots. Both builds use `version: 1`, but the [published schema](/schema/v1.json) is specific to this CLI.

## Account settings

Run `parcela config` to list settings or `parcela config path` to find the file, usually `~/.config/parcela/config.yaml`. On a [shared computer](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/shared-machines.html.md), choose a different `proxy.port` for each account.

Sharing is off by default. Run `parcela sharing` to preview the next start. Saved settings apply to primary checkouts unless you include previews. Your shell can also request sharing. Use `--no-share` with `up` or `restart` to override both, and omit other sharing flags.

See [sharing with another device](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/worktrees.html.md#share-with-another-device) for LAN, Tailscale and domain settings. Other users on this computer can reach local ports even with sharing off.

## Review tools

On Linux, `parcela server inbox` lists pull requests from one repository through a [configured GitHub App](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/worktrees.html.md#list-pull-requests-with-a-github-app). Listing a PR doesn't run its code. A worktree runs as you, so only start revisions you trust.

For experimental offline VM previews on Linux x86-64, follow the [personal dashboard setup](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/worktrees.html.md#capture-an-offline-pr-preview) or the [team viewer setup](https://github.com/lostcoords/parcela/blob/v0.14.0/examples/pr-review/team-previews.md). Both require approval of the exact commit and a separate launch confirmation. Keep credentials out of previews. Check [what leaves the machine](/privacy#github-inbox-and-vm-previews).

## Upgrade Parcela

When you move from 0.13 or earlier, the new server can't take over until you stop the old HTTP environments.

1. In each account, run `parcela status` and note the sharing settings. Run `parcela down` in each running HTTP checkout. Worker-only environments can stay up.
2. Run `parcela upgrade` for the shell installer or `brew upgrade parcela` for Homebrew. For other installs, use the [original package manager](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/cli.html.md#upgrade). The operator updates shared installations once.
3. Run `parcela server refresh` once per account. A stopped server stays stopped.
4. Restart each checkout you need with `parcela up --detach --no-share` for local access. For a shared run, check the intended flags with `parcela sharing` first. Verify with `parcela status --current`.
5. Sign in again with `parcela ui` and pair LAN browsers again. Linux LAN sharing needs Avahi and `libavahi-client.so.3`.

## Remove Parcela

Back up data you want to keep. Check `parcela config path` and `parcela server` for the paths your account uses.

1. Stop all your environments in this state directory with `parcela down --all-projects`. You can skip `parcela rm`. It runs any configured teardown hook, which can delete external data.
2. If you trusted the CA, run `parcela trust --remove` before deleting its certificate.
3. Undo any setup you chose with `parcela autostart disable` or `parcela relay uninstall`. Only the operator should remove a shared Linux LAN relay with `parcela relay uninstall --shared-lan`.
4. Run `parcela server stop`. Remove the binary with `brew uninstall parcela`, `cargo uninstall parcela` or, for the default script installation, `rm ~/.local/bin/parcela`.

Retained data and snapshots stay in `~/.local/state/parcela` by default. Review the [state locations](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/configuration.html.md#state-locations) before deleting anything. Keep Caddy if another app uses it.

## Command help

Run `parcela --help` for the command list or `parcela help up` for one command. The [0.14 CLI reference](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/cli.html.md) covers flags and environment variables. If a start fails, check the [0.14 troubleshooting guide](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/troubleshooting.html.md).
