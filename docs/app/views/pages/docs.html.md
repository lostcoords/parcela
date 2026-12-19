# Documentation

Run each checkout at its own HTTPS URL. Start with the task you need.

**Coming from 0.13 or earlier?** [Stop HTTP environments before upgrading to 0.14](/docs/faq#upgrade-parcela).

## Run a project

Start with one checkout. In a project named `shop`, the main app gets `https://shop.localhost:1443`. A second checkout named `signup` gets `https://signup-shop.localhost:1443`. Each has its own processes, ports and logs. Your app decides which data they share.

| I want to… | Start here |
| --- | --- |
| Run an existing app | [Install and start](/docs/getting-started) or [give the setup prompt to an agent](/docs/getting-started#install-it-with-your-agent). |
| Start a web app, API and workers together | [Declare services](/docs/frameworks), [Compose dependencies](/docs/configuration#compose), [hooks](/docs/configuration#hooks) and [tasks](/docs/configuration#tasks). |
| Give an agent its own checkout | [Create a Git worktree or jj workspace](/docs/worktrees#run-several-agents-at-once), [limit its lifetime](/docs/cli#time-limits-for-previews) and [clean up](/docs/worktrees#clean-up). |
| Keep test data separate | [Choose a database strategy](/docs/frameworks#separate-data) or [copy a stopped environment’s declared data](/docs/worktrees#reproduce-a-test-dataset). |
| See what is running | Open the [dashboard](/docs/cli#ui) with `parcela ui` or use the [app widget](/docs/cli#app-widget) for the current checkout. |
| Return to a stopped app | [Open a local bookmark](/docs/worktrees#start-a-worktree-from-a-bookmark) or [restart a shared bookmark as its owner](/docs/shared-machines#reopen-a-stopped-shared-bookmark). |
| Fix a failed start or interrupted run | Check [status and recovery](/docs/cli#status), [logs](/docs/cli#logs) and [troubleshooting](/docs/troubleshooting). |

## Choose who can open the app

A fresh install listens on loopback. Other users of the same machine can reach local app ports. Keep your dashboard sign-in link private. Run `parcela sharing` to preview your settings and `parcela status --current` to check the running environment.

| Audience | How to share |
| --- | --- |
| This machine only | Use `parcela up --detach --no-share` to override saved defaults. For a running app, use [restart](/docs/cli#restart) with `--no-share`. |
| A phone on Wi-Fi | [Share on the LAN](/docs/worktrees#share-on-the-same-network) and [approve the browser](/docs/cli#devices). |
| A colleague on your tailnet | Use a [temporary Tailscale Serve URL](/docs/worktrees#share-on-your-tailnet) or [stable account domains](/docs/shared-machines#use-a-tailscale-service). |
| Users of a shared development machine | [Assign account ports](/docs/shared-machines), then choose a shared LAN relay or [route your domain through a front proxy](/docs/shared-machines#route-a-shared-domain). |

## Review a pull request

Opening a PR starts no code. Choose the workflow based on whether you trust the revision and who needs to see it.

- [List open PRs](/docs/worktrees#list-pull-requests-with-a-github-app) without launching anything.
- For a trusted branch, [create a worktree](/docs/cli#create). Its commands run with your OS permissions.
- For a revision that needs isolation, [inspect and confirm an offline VM](/docs/worktrees#capture-an-offline-pr-preview) in your private dashboard. The experimental [team viewer](/docs/shared-machines#team-review-workflow) adds separate GitHub sign-in and one read-only observer. Both VM workflows require a prepared Linux x86-64 host.

## Reference

[CLI](/docs/cli) lists commands and flags. [Configuration](/docs/configuration) lists fields and runtime variables. [FAQ](/docs/faq) covers trust, platforms, upgrades, and removal. [Telemetry](/docs/telemetry) lists privacy controls.

## Example and internals

The [tutorial](/docs/tutorial) builds a page, API, worker, and second environment. [How it works](/docs/how-it-works) follows a request to your app. [Architecture](/docs/architecture) explains process ownership and recovery. [Contributing](/docs/contributing) covers development and verification.

## Read the docs from a tool

Start with the [agent guide](/llms.txt). Append `.md` to a page URL or send `Accept: text/markdown` for the Markdown source. The homepage is [index.md](/index.md).

The [JSON catalog](/api/docs.json) lists the pages and their URLs. Fetch a guide by slug, for example [the CLI reference](/api/docs/cli.json). The [OpenAPI description](/openapi.json) covers both read-only requests. The site has no access to your local environments.
