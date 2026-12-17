# Shared machines

An account here means a Linux or macOS user. Parcela needs no signup or hosted control server. Each user runs the CLI, Caddy and a local dashboard on this computer. By default, settings live in `~/.config/parcela/config.yaml` and the registry, logs and certificates live under `~/.local/state/parcela/`. [Usage telemetry](/docs/telemetry) is separate and can be disabled.

Two people can run Parcela on one computer if they trust each other and the programs each person runs. Give each account its own proxy port. Keep the default private state directories separate.

## Decide who can use the dashboard

Run `parcela ui` as the account that owns the proxy and open the private link in that account's browser profile. Use a trusted HTTPS connection. The link works once, expires after five minutes and replaces any unused link. Keep it out of chat, screenshots and logs. The dashboard session lasts up to 12 hours and ends when the proxy restarts.

An unsigned browser can load the sign-in page. It needs a session to see the inventory, approve devices, read logs or start and stop environments. To use the debug menu in a local app, choose **Allow access** and confirm the hostname on the signed-in dashboard. Approve only trusted apps. Scripts on that origin can then control the project's environments and see logs and opened files.

Loopback is shared by the whole computer. Other accounts can reach the app itself and its backend ports. Disabling the badge or using `--no-share` does not isolate them. Processes running as you can use the CLI directly. For independent trust boundaries, run each account's apps inside a separate machine or VM with private networking.

## Pick one port per account

With the default settings, the first proxy listens on port 1443. The second refuses to take over the port. Each account has its own settings, certificate authority and registry, so the second proxy cannot reuse the first one's routes.

Leave the first account on 1443. In the second account, before starting any environments, run the following in a configured project. Choose another free port if 2443 is busy.

```sh
parcela config set proxy.port 2443
parcela doctor
parcela up --detach --no-share
parcela url
```

For a project named `shop`, the first account gets `https://shop.localhost:1443` and the second gets `https://shop.localhost:2443`. Use different browser profiles if you test both from one account. Cookies for the same hostname can cross ports.

Use `parcela proxy status` in each account to check the listener. Changing `proxy.port` moves a running proxy. Restart affected environments to refresh their URLs. The [relay](/docs/cli#relay) uses machine-wide ports 443 and 80 when available. Leave it off for this setup.

## How the listeners fit together

The relay and a front proxy serve different addresses. A front proxy bound to the machine’s tailnet IP can use port 443 while a local relay listens on loopback 443. A wildcard bind on all addresses can conflict with both. The relay forwards TCP to one account. It cannot select an account by hostname.

| Browser address | First listener | Next hop |
| --- | --- | --- |
| `https://shop.localhost:1443` | The first user’s Caddy on loopback | The app |
| `https://shop.localhost:2443` | The second user’s Caddy on loopback | The other app |
| `https://shop.localhost` | Optional loopback relay on 443 | One chosen user’s HTTPS port |
| `https://shop.dev.example.com` | A separate front proxy on the tailnet IP, port 443 | The selected user’s loopback HTTP port |

## Check the other ports and certificates

Each registry tracks its own backend ports. If both people run many services at once, the second account can reserve a different range for its own allocations with `parcela config set ports.backend 30000-30999`. Check fixed ports in project commands separately.

Use `parcela trust --print` to find the public CA certificate for the current account. To check an app without changing system trust, run the following from its checkout.

```sh
curl --cacert "$(parcela trust --print)" "$(parcela url)"
```

Discuss system trust with everyone who uses the machine before accepting a password prompt. Keep private keys and state directories in their owner's account.

## Route a shared domain

One wildcard pointing at one port serves one account. For example, a front proxy that forwards all of `*.dev.example.com` to `127.0.0.1:1480` can only reach the account listening there. The second person's local HTTPS port has no effect on that route.

To share both accounts, assign distinct names and [domain ports](/docs/cli#config). For example, route `shop.dev.example.com` to the first account and `review.dev.example.com` to the second. The front proxy must preserve the hostname. Configure the second account to use port 1481 for domain sharing. Keep both domain listeners on loopback.

For a one-off test, run the first command in the first account's `shop` project and the second command in the second account's `review` project. Set the second account's HTTPS port first, as above. Start with stopped projects.

```sh
parcela up --detach --domain dev.example.com --domain-port 1480
parcela up --detach --domain dev.example.com --domain-port 1481
```

Inside the existing [wildcard Caddy site](/docs/worktrees#share-under-your-own-domain), replace its single `reverse_proxy` line with these handlers. Keep the existing bind address, TLS configuration and access controls.

```text
@review host review.dev.example.com
handle @review {
    reverse_proxy 127.0.0.1:1481
}
handle {
    reverse_proxy 127.0.0.1:1480
}
```

Caddy forwards the request internally. The browser keeps its HTTPS URL. Add the second account's other hostnames to the matcher, including any API and preview names. All unmatched names go to the first account. If both accounts need the same project name, give one a different environment name or a separate wildcard domain with its own DNS and certificate.

```mermaid
flowchart TD
    Client["Authorized device"] -->|"HTTPS 443"| Front["Front proxy"]
    Front -->|"shop.dev.example.com"| First["HTTP 127.0.0.1:1480"]
    Front -->|"review.dev.example.com"| Second["HTTP 127.0.0.1:1481"]
    Local["Local browser"] -->|"HTTPS 1443"| A["First account's Caddy"]
    Local -->|"HTTPS 2443"| B["Second account's Caddy"]
    First --> A
    Second --> B
    A -->|"HTTP"| Shop["Shop on port 20001"]
    B -->|"HTTP"| Review["Review on port 30001"]
```

The backend ports in this example are leases. Use the URLs from `parcela status --current` instead of hardcoding those ports. See [Architecture](/docs/architecture#sharing-for-one-run) for the LAN and Tailscale paths. Use `--no-share` to override sharing defaults for one local run.
