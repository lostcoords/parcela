# Get started

Already paired? Open your dashboard bookmark in that browser profile. In **Projects**, select your checkout to see its status, read logs or restart a service.

To develop a separate change, open **Checkouts** in **Projects**, choose the source folder and select **New checkout**. Review the source revision and folder, then create the stopped checkout. Select **Start** to review its commands and data. If your tools come from your terminal, use the start command shown for the new folder on the host.

[Pair another browser or recover your bookmark](/docs/shared-machines#pair-a-browser-over-ssh). For terminal options, use [the CLI reference](/docs/cli).

## Install it by hand

On a machine with Parcela already installed, ask the administrator to enroll your operating system login. Sign in again to pick up the new permissions. If you're setting up the machine yourself, follow the [native installation guide](/docs/installation).

Run `parcela doctor`. Check the login and the HTTPS port. Your user service may be stopped before the first run. [Check certificate trust](#open-the-https-address) separately.

## Install it with your agent

Paste this prompt in a trusted checkout. Use `parcela init --prompt` for instructions from the installed CLI.

```text
Set up Parcela for this repository so I can run two worktrees side by side.

Read the repository instructions and the development scripts. Check
parcela --version and parcela --help. If it isn't installed, explain
the options before changing the machine. Never change system trust,
expose a service or copy credentials. Don't read private input files.

Identify each foreground command and its readiness check.
Show where PostgreSQL data, uploads,
queues and caches live. Point out effects on other checkouts.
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

## Review the project

In the checkout, run `parcela init`. With an existing `parcela.yaml`, it shows what will run without starting services or reading private inputs. Review the hooks too. A setup script may create a database or contact an external service.

If there's no file yet, [configure your app](/docs/frameworks) or [try the Python example](/docs/tutorial).

Select the runtime you normally use in this terminal. Parcela remembers this checkout's [tool directories](/docs/configuration#how-parcela-finds-tools) for the dashboard. Give the app any required secrets through [private inputs](/docs/configuration#private-inputs).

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

Run `parcela ui` in a private terminal. If you see a choice, type `l` and press Enter for a local link. Open the one-use link on this computer. Keep the sign-in link out of chat and logs.

In the [dashboard](/docs/dashboard), choose your project under **Projects**. Find the checkout by its path. Each web service has its own URL.

## Stop the app

Run `parcela down` in the same checkout. The services stop. Your files, data and reserved names stay in place for the next run.

To compare two changes side by side, [create a second checkout](/docs/worktrees).
