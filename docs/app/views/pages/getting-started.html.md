
# Get started

Set up Parcela so `parcela up` starts your app. Open it at a local HTTPS URL such as `https://shop.localhost:1443`.

Start with a project you can already run locally on macOS or Linux. Use the agent prompt below, or [follow the manual steps](#install-it-by-hand).

This guide covers the released CLI. The [native installation under development](/docs/architecture#native-installation-under-development) has a separate test procedure.

You need no Parcela account or server installation. On a [shared computer](/docs/shared-machines), check for an existing CLI with `parcela --version` and choose a separate HTTPS port for your user.

No project handy? [Try the example app in five minutes](/docs/tutorial). Run two checkouts on local HTTPS, read a different SQLite greeting in each, then remove both.

## Install it with your agent

Open your project in your coding agent. Copy the prompt below and paste it into a new session. If you already have Parcela, `parcela init --prompt` prints the same instructions for your installed version. It reads no project files and writes nothing.

```text
Set up Parcela for this repository so I can run two worktrees side by side.

Read the repository instructions and how the app starts today. Check the
README, dev scripts, process files, Compose and example configuration.
Don't read secrets, print credentials or copy .env files.

Read https://parcela.run/docs/getting-started.md and
https://parcela.run/docs/frameworks.md and consult
https://parcela.run/docs/configuration.md for the YAML format.
If Parcela is installed, check its version and read parcela --skill.
Otherwise confirm the installation method with me first.

Before changing anything, show me a short plan. For each service and
dependency, say what can be shared, what needs a separate instance or
namespace, how each checkout reaches it, and what cleanup would remove.
Check PostgreSQL, Redis, queues, uploads, local ports and external APIs.
Prefer one local PostgreSQL server with a database per environment when
compatible. Check the actual connection target before any data changes.

If parcela.yaml is missing, preview the suggested configuration with
parcela init --dry-run. Review it before writing. Preserve existing files.
Reuse the project's commands. Create or update parcela.yaml and any
small project scripts needed. Bind HTTP services to 127.0.0.1:$PORT.
Separate runtime files with PARCELA_DATA_DIR. Use PARCELA_ENVIRONMENT_ID
for unique external resource names. Keep setup repeatable. Never drop
data on teardown by default.

Ask before creating worktrees, provisioning or migrating databases,
seeding, starting workers with external effects or changing trust or
sharing. Never use production data. Preview the plan with parcela context.
Run parcela doctor and parcela sharing. Check who can reach a shared URL
before enabling it. In a new checkout, inspect preview defaults
with parcela sharing --name review before registration.
With approval, start locally using parcela up --detach --no-share.
Verify two checkouts have different URLs and independent data using
a disposable test record. Stop one and check the other still works.
Show the files changed, what you verified, what remains running and
how to stop and clean up safely. Report any steps you couldn't verify.
```

For example, a web process and its worker often need the **same database within one checkout**. A second checkout needs its own database so a migration on one branch cannot change the other branch's tables. Review [how to separate PostgreSQL data](/docs/frameworks#postgresql) before approving the plan.

## Install it by hand

1. If Parcela is already installed, skip to step 2. The installer writes to `~/.local/bin` without `sudo` and installs Caddy when needed.

   ```sh
   curl -fsSL https://parcela.run/install.sh | sh
   ```

   With Homebrew, use `brew install lostcoords/tap/parcela` instead. For a nightly build, add `sh -s -- --nightly` to the installer command. For a source build, use `cargo install --git https://github.com/lostcoords/parcela --locked` and install [Caddy](https://caddyserver.com/docs/install) separately.

2. From your project root, preview the configuration.

   ```sh
   parcela init --dry-run
   ```

   This prints the proposed `parcela.yaml` without writing files or running your project. Review it, then run `parcela init` to create the file. If the file already exists, review it directly. Parcela can suggest commands for Vite, Next.js, Rails and Django. If it cannot detect a command, supply one with `parcela init --command 'your command here'`. Each HTTP service must listen on `127.0.0.1:$PORT` and answer its `http.healthcheck` path with a 2xx response.

3. Check the configuration and tools.

   ```sh
   parcela doctor
   parcela sharing
   ```

   Fix any failed checks before starting. [Configure your app](/docs/frameworks) covers workers, databases, and setup hooks. Separate URLs do not separate data.

4. Start locally. The `--no-share` flag disables network sharing for this run, even if your account has saved sharing defaults. Other users of this machine can still reach loopback services.

   ```sh
   parcela up --detach --no-share
   ```

   Open the HTTPS URL in the output. The first `up` in a terminal offers to trust the local certificate authority behind your system's password prompt. Scripts and agents never change trust. If your browser warns, run `parcela trust` in a terminal, then restart the browser. For a command-line check without system trust, use `curl --cacert "$(parcela trust --print)" "$(parcela url)"`.

5. Run `parcela ui` to get a private [dashboard link](/docs/cli#ui). Open it within five minutes. Expand your worktree under **Environments** to see its services and logs.

6. To inspect logs and stop the environment from the terminal, run these commands.

   ```sh
   parcela logs
   parcela down
   ```

   `down` stops this checkout’s processes and keeps your source and data. The local server stays available for the dashboard and other worktrees.

## Everyday commands

| Goal | Command |
| --- | --- |
| Check the local HTTPS server | `parcela server` |
| Check this environment | `parcela status --current` |
| Read one service's output | `parcela logs web --tail 50` |
| Apply configuration changes locally | `parcela restart --detach --no-share` |
| Run a configured task | `parcela task test` |
| Print an API URL | `parcela url api` |
| List checkouts | `parcela status` |

[Configure your app](/docs/frameworks) to add services and data. [Worktrees and agents](/docs/worktrees) covers parallel copies. For a complete example, follow the [tutorial](/docs/tutorial). Upgrades and removal are in the [FAQ](/docs/faq#upgrade-parcela).
