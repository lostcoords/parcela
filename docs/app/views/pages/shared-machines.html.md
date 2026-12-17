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
| `https://alice--shop.dev.example.com` | A separate front proxy on the tailnet IP, port 443 | The selected user’s loopback HTTP port |

## Check the other ports and certificates

Each registry tracks its own backend ports. If both people run many services at once, the second account can reserve a different range for its own allocations with `parcela config set ports.backend 30000-30999`. Check fixed ports in project commands separately.

Use `parcela trust --print` to find the public CA certificate for the current account. To check an app without changing system trust, run the following from its checkout.

```sh
curl --cacert "$(parcela trust --print)" "$(parcela url)"
```

Discuss system trust with everyone who uses the machine before accepting a password prompt. Keep private keys and state directories in their owner's account.

## Choose who can open the app

The front proxy decides who can reach a domain. Once through, visitors can use the app, including any writes the app permits. The shared widget has read-only controls. A visitor gets no dashboard session.

To require your approval for each browser on each domain host, run these commands in the account that owns the environment. Repeat any one-off sharing flags when restarting.

```sh
parcela config set sharing.pair_domains true
parcela restart --detach
parcela devices
```

Have the visitor open the page. Check the ID on their waiting screen with them before running `parcela devices approve ID`. Use `parcela devices revoke ID` to block further requests. Approval lasts up to 12 hours and ends when the environment restarts. API calls without approval receive a 403. Use application authentication for accounts and permissions inside the app.

Pairing applies to domain routes only. A LAN share has its own approval. Direct backend ports, local URLs and Tailscale Serve bypass domain approval. Use `parcela restart --detach --no-share` to withdraw all shared URLs for this run.

## Route a shared domain

One wildcard pointing at one port serves one account. For example, a front proxy that forwards all of `*.dev.example.com` to `127.0.0.1:1480` can only reach the account listening there. The second person's local HTTPS port has no effect on that route.

If each person already has a wildcard such as `*.alice.example.com` and `*.bob.example.com`, forward each zone to its own loopback port and leave prefixes unset. For a single wildcard, give each account its own prefix and loopback port. Alice and Bob can both run a project called `shop` and a preview called `review`. The prefix goes before the full service name, so one wildcard certificate still covers every route.

| Service | Alice | Bob |
| --- | --- | --- |
| Primary | `alice--shop.dev.example.com` | `bob--shop.dev.example.com` |
| Preview | `alice--review-shop.dev.example.com` | `bob--review-shop.dev.example.com` |
| Preview API | `alice--api-review-shop.dev.example.com` | `bob--api-review-shop.dev.example.com` |

The administrator configures the [wildcard Caddy site](/docs/worktrees#share-under-your-own-domain). Keep its private bind address and TLS settings. Put access checks and forwarding in the same [Caddy route block](https://caddyserver.com/docs/caddyfile/directives/route) so they run in that order. Adapt the example’s allowed addresses to your network and retain any additional authentication checks before the first proxy directive.

```text
@outside not remote_ip 100.64.0.0/10 fd7a:115c:a1e0::/48
@alice expression `{http.request.host}.matches("(?i)^alice--")`
@bob expression `{http.request.host}.matches("(?i)^bob--")`
route {
    respond @outside "Tailnet access required" 403
    reverse_proxy @alice 127.0.0.1:1480
    reverse_proxy @bob 127.0.0.1:1481
    respond "unknown account" 404
}
```

Set each person's prefix in their own shell. A prefix alone leaves sharing off. For a single run, Alice uses the following commands.

```sh
parcela config set sharing.domain_prefix alice
parcela up --detach --domain dev.example.com --domain-port 1480
```

Bob uses a different local HTTPS port and domain port.

```sh
parcela config set proxy.port 2443
parcela config set sharing.domain_prefix bob
parcela up --detach --domain dev.example.com --domain-port 1481
```

To opt in to sharing future HTTP projects, Bob can save the domain and port. Alice uses the same domain with port 1480.

```sh
parcela config add sharing.domains dev.example.com
parcela config set sharing.domain_port 1481
parcela sharing
```

Restart existing runs to pick up a new prefix. Pass the domain and port again for one-off runs. `--no-share` keeps a run local. To stop sharing by default, unset `sharing.domains`. The prefix stays available for explicit shares until you unset `sharing.domain_prefix`.

```mermaid
flowchart TD
    Client["Authorized device"] -->|"HTTPS 443"| Front["Machine Caddy · wildcard TLS"]
    Front -->|"alice--shop.dev.example.com"| First["HTTP 127.0.0.1:1480"]
    Front -->|"bob--shop.dev.example.com"| Second["HTTP 127.0.0.1:1481"]
    Front -->|"Unknown prefix"| Deny["404"]
    Local["Local browser"] -->|"HTTPS 1443"| A["Alice's Parcela Caddy"]
    Local -->|"HTTPS 2443"| B["Bob's Parcela Caddy"]
    First --> A
    Second --> B
    A -->|"HTTP"| Shop["Alice's shop on 20001"]
    B -->|"HTTP"| Review["Bob's shop on 30001"]
```

During a migration, an older project called `alice--shop` could claim the same URL as Alice’s prefixed `shop`. For two claims in the same proxy on the same port, Parcela withdraws that domain for both environments. Local URLs and other domains keep working. Stop the conflicting run or restart it with a distinct prefix. The remaining route returns automatically.

The front proxy preserves the hostname. Each account's Caddy accepts only names that its running environments have published. The backend ports shown here are leases. Check `parcela status --current` for actual URLs.

These prefixes route requests. Anyone with access to the front proxy can try either prefix, and other local users can bind a free loopback port. Restrict access at the front proxy. Use separate machines or VMs for mutually untrusted users.
