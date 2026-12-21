# Privacy

Your project commands run as your operating system user. They can read files you can read and contact other services. Review `parcela.yaml` before starting a checkout, even if you plan to keep the app local.

Parcela keeps runtime data and certificates on the host. Keep logs private because project commands can print credentials. Other users on the same computer can connect to local app ports.

Parcela does not send CLI command telemetry.

An app starts on this computer. With an optional [sharing build](/docs/sharing), the owner can share one service and approve individual browsers. LAN sharing advertises a name on the local network. Private tailnet access uses a device for the installation. Public certificate logs can reveal its name or a service name.

[Dashboard pairing](/docs/shared-machines#pair-a-browser-over-ssh) and app access need separate approvals. For each approved app browser, the owner can see the last HTTP response status and time. Parcela keeps that record in memory until the grant ends. It excludes the request path, headers and content. Run `parcela unshare` to withdraw sharing for the run.

## Private pull requests

The optional Linux [review inbox](/docs/reviews) uses a separate service. GitHub sign-in checks your identity and access to one private repository. When you refresh the inbox, the service fetches open pull requests with a read-only token. The installed inbox can't run a PR.

In isolated tests of native VM previews, the guest has no network adapter. The preview sends JavaScript to the reviewer's browser, where it can make requests from that computer. Closing the VM doesn't erase data the browser saved.

## This website

This site uses Umami to measure page views and performance. It also records actions such as following the GitHub link or copying code. A copy event includes the page path and code block ID. Documentation search runs in your browser.

[Contact the maintainers](/contact) with questions about privacy.
