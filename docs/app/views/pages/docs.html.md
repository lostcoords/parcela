# Documentation

Run each checkout at its own HTTPS URL. Start with the task you need.

| Page | Use it to |
| --- | --- |
| [Get started](/docs/getting-started) | Install Parcela and run your existing app. |
| [Configure your app](/docs/frameworks) | Declare services, separate data, and connect your framework. |
| [Worktrees and agents](/docs/worktrees) | Run parallel checkouts and share one with another device. |
| [Dashboard](/docs/cli#ui) | Find a route, inspect logs or create a worktree in your browser. |
| [GitHub reviews](/docs/worktrees#reviewing-an-agents-pull-request) | Connect a repository and inspect an approved revision in a disposable VM. |
| [Shared machines](/docs/shared-machines) | Share one installation, assign ports and route wildcard domains. |
| [Troubleshooting](/docs/troubleshooting) | Diagnose startup, routing, and certificate problems. |

## Reference

[CLI](/docs/cli) lists commands and flags. [Configuration](/docs/configuration) lists fields and runtime variables. [FAQ](/docs/faq) covers trust, platforms, upgrades, and removal. [Telemetry](/docs/telemetry) lists privacy controls.

## Example and internals

The [tutorial](/docs/tutorial) builds a page, API, worker, and second environment. [How it works](/docs/how-it-works) follows a request to your app. [Architecture](/docs/architecture) explains process ownership and recovery. [Contributing](/docs/contributing) covers development and verification.

## Read the docs from a tool

Start with the [agent guide](/llms.txt). Append `.md` to a page URL or send `Accept: text/markdown` for the Markdown source. The homepage is [index.md](/index.md).

The [JSON catalog](/api/docs.json) lists the pages and their URLs. Fetch a guide by slug, for example [the CLI reference](/api/docs/cli.json). The [OpenAPI description](/openapi.json) covers both read-only requests. The site has no access to your local environments.
