# Documentation

To run a second copy of your app, open its checkout and run `parcela up`. Each checkout gets its own processes and local HTTPS addresses. Two copies can still write to the same database.

## Which build do you have?

Run `parcela --version`. A version containing `-native` uses the administrator-installed build described here. It's available for testing on Linux. If you installed Parcela with Homebrew or the download script, see the [published CLI guide](/docs/released).

## Start an app

| What you have | Where to start |
| --- | --- |
| An enrolled account and a `parcela.yaml` file | [Check the commands and start the app](/docs/getting-started) |
| A working development server | [Describe how to run it](/docs/frameworks) |
| Python 3 and an empty directory | [Try two copies of a small site](/docs/tutorial) |
| A machine to set up for developers | [Install the native build](/docs/installation) |

## Work on a checkout

- [Open the dashboard](/docs/dashboard) to see which copy is running and read a service's logs.
- [Create a worktree](/docs/worktrees) to compare a change with the original.
- [Keep app data separate](/docs/frameworks#separate-data) before running a second worker.
- [Find out why a URL stopped working](/docs/troubleshooting) without restarting every project.

## Give someone access

A `.localhost` link always opens on the reader's own computer. [Private sharing](/docs/sharing) needs an optional build and an explicit grant. For a server without a desktop, read about [pairing a browser](/docs/shared-machines#pair-a-browser-over-ssh).

[Pull request previews](/docs/reviews) have a separate approval process. The native pilot can't launch a pull request.

## Look up a detail

[CLI reference](/docs/cli) · [Configuration](/docs/configuration) · [How it works](/docs/how-it-works) · [Architecture](/docs/architecture) · [FAQ](/docs/faq)

For a plain text copy, add `.md` to a guide's URL. The [page catalog](/api/docs.json) lists every guide and its Markdown address.
