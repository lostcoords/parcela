# Documentation

Run two checkouts of a project side by side, each at its own local HTTPS address. A checkout is a folder with one version of your code, such as a Git worktree or a jj workspace.

## Start an app

- [**Run an existing project** Review `parcela.yaml` and open your first local HTTPS address.](/docs/getting-started)
- [**Configure your app** Use the command you already run to start your development server.](/docs/frameworks)
- [**Run the tutorial** Use Python 3 to run two copies of a small site. Edit a file and see which copy changes.](/docs/tutorial)
- [**Install on Linux** Set up the machine and enroll the accounts that can use Parcela.](/docs/installation)

## Before you start

These guides cover the native [machine installation](/docs/installation), available for testing on Linux. Run `parcela --version` on the computer that holds your checkout. Earlier published binaries use a different setup.

Each checkout gets its own processes and addresses. Two copies can still write to the same database. [Check where your app stores data](/docs/frameworks#separate-data) before you run the second copy.

## Work on a checkout

- [Open the dashboard](/docs/dashboard) to see which copy is running and read a service's logs.
- [Create a worktree](/docs/worktrees) to compare a change with the original.
- [Troubleshoot a URL](/docs/troubleshooting) when the app starts but the page won't load.

## Give someone access

A `.localhost` link points to the computer that opens it. With sharing enabled, you can [share a service](/docs/sharing) and approve a visitor's browser.

To manage your own projects on a remote machine, [pair a browser over SSH](/docs/shared-machines#pair-a-browser-over-ssh). Pairing gives you dashboard access. Each shared app has its own browser approval.

[Pull request previews](/docs/reviews) have a separate approval process. The native pilot can't launch a pull request.

## Look up a detail

[CLI reference](/docs/cli) · [Configuration](/docs/configuration) · [How it works](/docs/how-it-works) · [Architecture](/docs/architecture) · [FAQ](/docs/faq)

For a plain text copy, add `.md` to a guide's URL. The [page catalog](/api/docs.json) lists every guide and its Markdown address.
