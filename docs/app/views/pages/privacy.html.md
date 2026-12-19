# Privacy

## Your checkouts

Parcela keeps its registry, logs, certificates and runtime data on the machine where you run it. Services run as your operating system user. Other local users may be able to reach an app's listening port. Review [shared machines](/docs/shared-machines) before using a shared computer.

Run `parcela sharing` to check your defaults. Start with `parcela up --no-share` to keep a new run local. For a running environment, use `parcela restart --no-share`.

Visitors who can open a domain can use the app with whatever access the app grants. Enable [browser approval](/docs/shared-machines#choose-who-can-open-the-app) to limit domain access. The local dashboard has its own sign-in.

## Optional GitHub access

The [pull request inbox](/docs/worktrees#reviewing-an-agents-pull-request) sends the configured repository name to GitHub. A manual refresh lists PR titles, authors, branches and commits. The dashboard clears the list after five minutes. On Linux, `parcela server inbox` uses the configured GitHub App. For a dashboard refresh, a reviewer token takes precedence when configured. Parcela passes that token to a separate GitHub CLI invocation.

[VM preview](/docs/worktrees#capture-an-offline-pr-preview) inspection requests review history and source objects from GitHub. The server keeps the verified bundle in memory for confirmation. Only project files enter the guest. The private dashboard receives a screenshot or a sequence of frames. The host rechecks GitHub approval during interaction.

The guest app sees the clicks and keys you send. Never enter passwords or real customer data. Treat the frames as sensitive. Dismissing a preview cannot erase copies you or a browser extension saved. Host swap and crash reporting follow your OS settings.

If you enable [check reporting](/docs/worktrees#report-preview-status-on-github), a GitHub App publishes preview status on the reviewed commit. The check excludes private dashboard links and screenshots.

The optional [team viewer](/docs/shared-machines#team-review-workflow) polls one repository every minute and uses GitHub sign-in to check identity and repository access. Sessions last up to 15 minutes. User tokens stay in memory. An approved observer can see frames for the current run. The host records acknowledged check IDs on disk to close interrupted checks. Enabling `publish_links` discloses the viewer URL in GitHub check details. The link does not grant access.

## CLI telemetry

After the first run, the CLI can send a command event to parcela.run. The site checks the fields and forwards valid events to PostHog in the US. A random install ID groups events from one installation. Events include the command name, flag names, duration range and exit code. They exclude paths, flag values and logs.

Use `parcela telemetry disable` to save your preference or set `DO_NOT_TRACK=1` for a command. The [telemetry reference](/docs/telemetry) lists the fields and explains how to inspect an event.

## This website

We use Umami to measure page views, performance and actions such as opening GitHub or copying code. The code copy event includes the page path and block ID. The docs search runs in your browser. The CLI telemetry setting applies only to the CLI.

[Contact the maintainers](/contact) with questions about these practices.
