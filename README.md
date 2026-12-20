<p align="center">
  <img src="assets/brand/logo.png" alt="Fence Buddy, the Parcela mascot" width="132">
</p>

<h1 align="center">Parcela</h1>

<p align="center">
  Run a different checkout in each browser tab.
</p>

<p align="center">
  <a href="docs/app/views/pages/getting-started.html.md">Get started</a> ·
  <a href="docs/app/views/pages/tutorial.html.md">Try two checkouts</a> ·
  <a href="docs/app/views/pages/architecture.html.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

Keep your main branch running while you try a change in a Git worktree or jj workspace. Parcela starts the servers and workers in each checkout, waits for them to respond and prints an HTTPS address for each web service. Stop one checkout and the other keeps running.

## Which build do you have?

Run `parcela --version` on the machine with your code.

| Version | How to get started |
| --- | --- |
| Contains `-native` | Follow the [Linux pilot guide](docs/app/views/pages/installation.html.md). An administrator installs Parcela once and enrolls each developer's login. The built-in Rust proxy serves HTTPS. |
| Published 0.14.x | Use the [published CLI guide](docs/app/views/pages/released.html.md) for Homebrew, the download script and upgrades from 0.13. This build uses Caddy on Linux and macOS. |

The commands below use the native build. Its archives are unsigned. See the [release checklist](specs/native-ingress-evidence.md) for the checks still open, including installation on macOS.

## Start an app

In a trusted checkout, run `parcela doctor` to check your enrollment. Run `parcela init` to see what the project will execute. If the project has no `parcela.yaml`, try the [Python example](examples/native) or adapt this one.

```yaml
version: 1
project: shop
services:
  web:
    command: bin/web --host 127.0.0.1 --port $PORT
    http:
      healthcheck: /up
  jobs:
    command: bin/jobs
```

Use commands that run in the foreground. Change `/up` to a path your server answers. Check where both commands write data before starting. Two checkouts can still use the same database.

```sh
parcela up
parcela ui
```

Open the app address from `up`. The one-use dashboard link from `ui` is for a browser on the same computer. Keep it private. If the browser warns about HTTPS, [verify the installation's CA](docs/app/views/pages/getting-started.html.md#open-the-https-address) before you trust it.

In the [dashboard](docs/app/views/pages/dashboard.html.md), choose `shop` under **Projects** to find the `web` URL and read the `jobs` logs.

Start in the terminal where your usual tools work. Parcela remembers [eligible directories on your PATH](docs/app/views/pages/configuration.html.md#how-parcela-finds-tools) for later dashboard starts. It gives the app its own home directory. The app still runs with your account's file permissions.

## Compare two checkouts

In **Projects**, choose the source checkout and select **New worktree** for Git or **New workspace** for jj. Review the folder and commit. Your edits stay in the original directory. The new checkout starts stopped.

You can also run `parcela create signup` from your terminal. With jj, that command can record pending edits. Open the directory it prints, review the commands and give the new checkout its own [data settings](docs/app/views/pages/frameworks.html.md#separate-data). Run `parcela up` there to get a second address.

Run `parcela logs` in either checkout to see its output. Run `parcela down` in the one you're finished with. Its files, data and local address stay available for next time.

## Decide who can connect

Local apps listen on loopback. Other users on the same computer can reach them. [Each OS account](docs/app/views/pages/shared-machines.html.md) has its own user service. It starts projects with that account's permissions and controls access to its dashboard and logs.

A `.localhost` link opens on the computer running your browser. To manage the server from a Mac, enable the [private dashboard pilot](docs/app/views/pages/shared-machines.html.md#pair-a-browser-over-ssh) for your login. Run `ssh -t HOST parcela ui --pair` and approve one browser profile. Bookmark the private address. Later visits from that profile on the same computer open directly.

[Private sharing](docs/app/views/pages/sharing.html.md) requires an optional build, an approved network and an explicit action for one service. A link alone doesn't approve a visitor.

Only run code you trust in a worktree. The [pull request inbox](docs/app/views/pages/reviews.html.md) is read-only. So far, only isolated tests can launch a PR in a disposable virtual machine.

## Reference

- [Project configuration](docs/app/views/pages/configuration.html.md) and [CLI commands](docs/app/views/pages/cli.html.md)
- [Worktrees and coding agents](docs/app/views/pages/worktrees.html.md) and [operating skill](.agents/skills/parcela/SKILL.md)
- [Troubleshooting](docs/app/views/pages/troubleshooting.html.md) and [telemetry by build](docs/app/views/pages/telemetry.html.md)
- [Published documentation](https://parcela.run/docs) and [changelog](CHANGELOG.md)

## License

Copyright © 2026 LOST COORDS. Parcela is licensed under the [GNU Affero General Public License, version 3 only](LICENSE). See [COPYRIGHT](COPYRIGHT) for the project notice and third-party terms.
