# Get started

Start a checkout on your computer and open its local HTTPS address.

This guide uses the native Linux pilot. You'll need a checkout and the tools you normally use to run the app. You can also [ask your coding agent to set up the project](#install-it-with-your-agent).

Already paired with a server? Open your bookmark in the paired browser profile and [find your checkout in the dashboard](/docs/dashboard#find-your-checkout). You can [pair another browser or recover your bookmark](/docs/shared-machines#pair-a-browser-over-ssh) over SSH.

## Install it by hand

If you manage this machine, follow the [installation guide](/docs/installation). Otherwise, ask the administrator to enroll your operating system account. Sign in again to pick up the new permissions.

In your usual terminal, check the version and account.

```sh
parcela --version
parcela doctor
```

Check your login and the HTTPS port. Your user service may be stopped before the first run. [Check certificate trust before opening the app](#open-the-https-address).

## Review the project

Open the checkout in your terminal. If there's no `parcela.yaml` yet, [configure your app](/docs/frameworks) or [try the Python example](/docs/tutorial).

```sh
parcela init
```

With an existing `parcela.yaml`, this shows the commands, readiness checks and variable names without starting services or reading private inputs. Review the hooks too. A setup script may create a database or contact an external service.

Select the runtime you normally use in this terminal. When you start the app, Parcela remembers this checkout's [tool directories](/docs/configuration#how-parcela-finds-tools) for the dashboard. Give the app any required secrets through [private inputs](/docs/configuration#private-inputs).

## Start locally

```sh
parcela up
```

Parcela waits for readiness and prints the local HTTPS addresses. When your shell prompt reappears, you can close the terminal. Your app keeps running. Copy the exact address from the output. A typical address looks like `https://shop-k4h7nv2q5z.localhost:1443`.

## Open the HTTPS address

Open the address on the same computer. The browser needs to trust this installation's certificate authority (CA). Compare the fingerprint in `parcela doctor` with the one your administrator recorded.

If you want to trust the CA on this machine, run `parcela trust` in a terminal and review the operating system prompt. Some browsers keep their own trust settings. If the fingerprints differ, stop and [check the installation](/docs/troubleshooting#the-browser-warns-about-the-certificate).

To check one request without changing system trust, save the certificate in a new directory. Replace the example URL with yours.

```sh
certdir=$(mktemp -d)
parcela trust --export > "$certdir/root.crt"
curl --cacert "$certdir/root.crt" https://shop-k4h7nv2q5z.localhost:1443/
```

## See what started

Run this command in a private terminal on the same computer.

```sh
parcela ui
```

If you see a choice, type `l` and press Enter for a local link. Open the one-use link on this computer. Keep it out of chat and logs.

In the [dashboard](/docs/dashboard), choose your project under **Projects**. Find the checkout by its path. Each web service has its own URL. To check progress in your terminal, run [`parcela status`](/docs/cli).

## Stop the app

Run this command in the checkout you started.

```sh
parcela down
```

The services stop. Your files, data and reserved names stay in place for the next run.

To run both branches at once, [create a second checkout](/docs/worktrees). You can also [create a stopped checkout from the dashboard](/docs/dashboard#add-a-checkout).

## Install it with your agent

Paste this prompt in a trusted checkout. Use `parcela init --prompt` for instructions from the installed CLI.

```text
Set up Parcela for this repository so I can run two worktrees side by side.

Read the repository instructions and the development scripts. Check
parcela --version and parcela --help. If it isn't installed, explain
the options before changing the machine. Never change system trust,
expose a service or copy credentials. Don't read private input files.

Identify each foreground command and its readiness check.
Show where PostgreSQL data, uploads, queues and caches live. Point out effects on other checkouts.
Use checkout-specific locations under PARCELA_DATA_DIR where suitable.

Read parcela init --prompt,
https://parcela.run/docs/frameworks.md and
https://parcela.run/docs/configuration.md.
Inspect an existing manifest with parcela init. Otherwise propose
parcela.yaml using the project's own commands. Bind each HTTP server
to 127.0.0.1 on its own $PORT. Run one-off tasks with the project's own tools.
List the names of any private inputs the owner needs to supply.
With approval, start locally with parcela up and check its readiness result.

Show the proposed changes first. Ask before running project commands.
Report the exact URL, what you verified and how to stop this checkout.
```
