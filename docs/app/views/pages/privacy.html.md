# Privacy

Your project commands run as your operating system user. They can read files you can read and contact other services. Review `parcela.yaml` before starting a checkout, even if you plan to keep the app local.

Both builds keep runtime data and certificates on the host. Keep logs private because project commands can print credentials. Other users on the same computer can connect to local app ports.

Check `parcela --version` to see which build you have. The [native pilot](/docs) includes `-native` in the version. The [published CLI](/docs/released) uses Caddy.

## Native pilot

Native builds don't send CLI command telemetry.

An app starts on this computer. With an optional [sharing build](/docs/sharing), the owner can share one service and approve individual browsers. LAN sharing advertises a name on the local network. Private tailnet access uses a device for the installation. Public certificate logs can reveal its name or a service name.

[Dashboard pairing](/docs/shared-machines#pair-a-browser-over-ssh) and app access need separate approvals. For each approved app browser, the owner can see the last HTTP response status and time. Parcela keeps that record in memory until the grant ends. It excludes the request path, headers and content. Run `parcela unshare` to withdraw sharing for the run.

### Private pull requests

The optional Linux [review inbox](/docs/reviews) uses a separate service. GitHub sign-in checks your identity and access to one private repository. When you refresh the inbox, the service fetches open pull requests with a read-only token. The installed inbox can't run a PR.

In isolated tests of native VM previews, the guest has no network adapter. The preview sends JavaScript to the reviewer's browser, where it can make requests from that computer. Closing the VM doesn't erase data the browser saved.

## Published CLI 0.14.x

By default, the first eligible command prints a notice. Later commands can send [telemetry](/docs/telemetry) to parcela.run. A random ID links events from the same state directory. The site checks the fields. If the operator has configured a project key, it forwards accepted events to PostHog in the US. Run `parcela telemetry disable` to save your preference or set `DO_NOT_TRACK=1` for a command.

Some terminal commands also check GitHub for a new release at most once a day. This setting is independent of telemetry. To skip automatic checks, use `parcela config set updates false` or set `PARCELA_NO_UPDATE=1`.

### Network access

Run `parcela sharing` to preview your [account settings](/docs/released#account-settings) and shell overrides. For local access, use `parcela up --detach --no-share` or, for an existing run, `parcela restart --detach --no-share`.

LAN sharing advertises a local name. The `--tailscale` option adds routes through Tailscale Serve. Anyone who can reach a shared domain can use the app, including any writes the app permits. To require [approval for each browser](https://github.com/lostcoords/parcela/blob/v0.14.0/docs/app/views/pages/shared-machines.html.md#choose-who-can-open-the-app), run `parcela config set sharing.pair_domains true` and restart the affected runs. App access doesn't sign a visitor in to the dashboard.

### GitHub inbox and VM previews

The optional [review tools](/docs/released#review-tools) send the configured repository name to GitHub. Refreshing the personal dashboard fetches PR titles and authors along with branch and commit details. The dashboard clears the results after five minutes.

On Linux, `parcela server inbox` uses the configured GitHub App. The dashboard prefers a reviewer token if you've set one. It passes that token to a separate GitHub CLI process. Anyone with a signed-in dashboard session can use the configured reviewer's existing approvals.

When you inspect a VM preview, Parcela requests review history and source objects from GitHub. The server holds the verified source bundle in memory while you decide whether to launch. Only project files go into the offline guest. The browser runs inside the VM and sends screenshots or frames to the private dashboard. The host rechecks approval during interaction.

The guest app receives your mouse and keyboard input. Keep passwords and customer data out of the preview. Closing it can't erase frames saved by you or a browser extension. Your operating system controls swap and crash reports.

### Team viewer and GitHub checks

The optional team viewer polls one repository every minute. It uses GitHub sign-in to check identity and repository access. Sessions last up to 15 minutes. User tokens stay in memory. An observer you approve can watch frames from that run.

If you enable check reporting, a GitHub App posts preview status on the reviewed commit. The host saves acknowledged check IDs on disk to close interrupted checks. The check excludes screenshots and private dashboard links. Turning on `publish_links` adds the team viewer URL to check details. Visitors still have to sign in.

## This website

This site uses Umami to measure page views and performance. It also records actions such as following the GitHub link or copying code. A copy event includes the page path and code block ID. Documentation search runs in your browser. The CLI telemetry setting doesn't affect this site.

[Contact the maintainers](/contact) with questions about privacy.
