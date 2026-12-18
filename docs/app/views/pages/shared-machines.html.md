# Shared machines

An account here means a Linux or macOS user. Parcela needs no signup or hosted control server. Each account has its own [Parcela server](/docs/cli#server) for Caddy and the local dashboard. `parcela ui` or `parcela up` with HTTP services starts it on demand. You don’t need to install another service or create another account. By default, settings live in `~/.config/parcela/config.yaml` and the registry, logs and certificates live under `~/.local/state/parcela/`. [Usage telemetry](/docs/telemetry) is separate and can be disabled.

Two people can run Parcela on one computer if they trust each other and the programs each person runs. Give each account its own proxy port. Keep the default private state directories separate.

## Share one CLI

A single read-only executable can serve all accounts. Keep each account’s configuration, state directory and proxy separate. On a machine managed with mise, pin the release in the system configuration. Apply updates through the same configuration. Parcela skips update prompts for mise installations.

Check which executable each shell selects before switching versions.

```sh
type -a parcela
mise which parcela
parcela --version
parcela server status
```

A copy in `~/.local/bin` can take precedence over the system shim. Check both interactive shells and automated commands. To try a development build, use a separate state directory and a free HTTPS port. The repository’s `scripts/check-live updates` tests upgrades with disposable state. A proxy refresh briefly interrupts routing and signs browsers out.

## Decide who can use the dashboard

Run `parcela ui` as the account that owns the proxy and open the private link in that account's browser profile. Use a trusted HTTPS connection. The link works once, expires after five minutes and replaces any unused link. Keep it out of chat, screenshots and logs. The dashboard session lasts up to 12 hours and ends when the proxy restarts.

An unsigned browser can load the sign-in page. It needs a session to see the inventory, approve devices, read logs or start and stop environments. To use the debug menu in a local app, choose **Allow access** and confirm the hostname on the signed-in dashboard. Approve only trusted apps. Scripts on that origin can then control the project's environments and see logs and opened files.

Loopback is shared by the whole computer. Other accounts can reach the app itself and its backend ports. Disabling the badge or using `--no-share` does not isolate them. Processes running as you can use the CLI directly. For independent trust boundaries, run each account's apps inside a separate machine or VM with private networking.

## Who runs a pull request review?

For solo reviews, use your own account. The [GitHub inbox](/docs/worktrees#reviewing-an-agents-pull-request) and [offline captures](/docs/worktrees#capture-an-offline-pr-preview) run through that account’s dashboard. Opening a pull request on GitHub does not start a preview.

For a trusted team working on the same checkouts, one OS account can own the projects. Everyone who can run Parcela commands as that account can run project code with its permissions. Give people who only need to try the app its shared URL. Keep the dashboard private.

For unattended work on Linux, the [optional Ansible example](https://github.com/lostcoords/parcela/tree/main/examples/team-server) prepares a dedicated non-login `parcela` account. Give it its own port. Keep personal checkouts and SSH keys out of that account.

Parcela does not yet provision a Tailscale node, broker remote sign-ins or run reviews automatically. You can already [select a separately managed Tailscale daemon](#use-a-dedicated-tailscale-node).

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

Use `parcela server status` in each account to check the listener. Changing `proxy.port` moves a running proxy. Restart affected environments to refresh their URLs. The [relay](/docs/cli#relay) uses machine-wide ports 443 and 80 when available. Leave it off for this setup.

## How the listeners fit together

The relay and a front proxy serve different addresses. A front proxy bound to the machine’s tailnet IP can use port 443 while a local relay listens on loopback 443. A wildcard bind on all addresses can conflict with both. The relay forwards TCP to one account. It cannot select an account by hostname.

| Browser address | First listener | Next hop |
| --- | --- | --- |
| `https://shop.localhost:1443` | The first user’s Caddy on loopback | The app |
| `https://shop.localhost:2443` | The second user’s Caddy on loopback | The other app |
| `https://shop.localhost` | Optional loopback relay on 443 | One chosen user’s HTTPS port |
| `https://shop.alice.example.com` | A separate front proxy on the tailnet IP, port 443 | The selected user’s loopback HTTP port |

## Check the other ports and certificates

Each registry tracks its own backend ports. If both people run many services at once, the second account can reserve a different range for its own allocations with `parcela config set ports.backend 30000-30999`. Check fixed ports in project commands separately.

Use `parcela trust --print` to find the public CA certificate for the current account. To check an app without changing system trust, run the following from its checkout.

```sh
curl --cacert "$(parcela trust --print)" "$(parcela url)"
```

Discuss system trust with everyone who uses the machine before accepting a password prompt. Keep private keys and state directories in their owner's account.

## Choose who can open the app

The front proxy decides who can reach a domain. Once through, visitors can use the app, including any writes the app permits. The shared widget has read-only controls. A visitor gets no dashboard session.

To require your approval for each browser on each domain host, run these commands in the account that owns the environment. A plain restart keeps the active domains and applies the stricter gate.

```sh
parcela config set sharing.pair_domains true
parcela restart --detach
parcela devices
```

Have the visitor open the page. Check the ID on their waiting screen with them before running `parcela devices approve ID`. Use `parcela devices deny ID` to decline a request or `parcela devices revoke ID` to remove existing access. Pending requests expire after 15 minutes. The browser can ask again by opening the link. Approval lasts up to 12 hours and ends when the environment restarts. API calls without approval receive a 403. Use application authentication for accounts and permissions inside the app.

Pairing applies to domain routes only. A LAN share has its own approval. Direct backend ports, local URLs and Tailscale Serve bypass domain approval. Use `parcela restart --detach --no-share` to withdraw all shared URLs for this run.

## Route a shared domain

Give the front proxy one destination for each wildcard. If only Alice publishes under `*.dev.example.com`, keep `shop.dev.example.com`. Bob can still work locally. For both accounts to publish a project named `shop`, give Bob a separate wildcard or assign one zone to each person.

| Account | Primary | Review worktree | Domain listener |
| --- | --- | --- | --- |
| Alice | `shop.alice.example.com` | `review-shop.alice.example.com` | `127.0.0.1:1480` |
| Bob | `shop.bob.example.com` | `review-shop.bob.example.com` | `127.0.0.1:1481` |

A browser request has one hostname. Both accounts cannot own the same hostname on the same listener. A certificate for `*.example.com` also won't cover a second label such as `shop.alice.example.com`. Configure DNS and TLS for each wildcard before enabling a route.

```mermaid
flowchart LR
    Phone["Authorized browser"] -->|"HTTPS 443"| Front["Operator's Caddy on tailnet IP"]
    Front -->|"*.alice.example.com"| First["HTTP 127.0.0.1:1480"]
    Front -->|"*.bob.example.com"| Second["HTTP 127.0.0.1:1481"]
    First -->|"shop"| A["Alice's web on 20001"]
    First -->|"review-shop"| R["Alice's preview on 20002"]
    Second -->|"shop"| B["Bob's web on 30001"]
```

In the front proxy's existing private HTTPS site, dispatch by host **after** the network access check. Preserve the original Host header. These Caddy directives assume the operator has already restricted the listener and configured certificates for both wildcards.

```caddyfile
@alice host *.alice.example.com
@bob host *.bob.example.com
handle @alice {
    reverse_proxy 127.0.0.1:1480
}
handle @bob {
    reverse_proxy 127.0.0.1:1481
}
handle {
    respond 404
}
```

Each account chooses its own zone. Alice can use `parcela up --detach --domain alice.example.com`. Bob runs the following in his own checkout.

```sh
parcela sharing --domain bob.example.com --domain-port 1481
parcela up --detach --domain bob.example.com --domain-port 1481
```

For regular use, Bob can save the domain with `parcela config add sharing.domains bob.example.com` and then `parcela config set sharing.domain_port 1481`. This applies to **all primary projects** in his account. Previews still need a sharing flag unless he enables `sharing.previews`. For a private run, use `--no-share`.

The front proxy selects a destination. It does not sign in the visitor. A free loopback port can also be claimed by another local user. Use this arrangement only with trusted accounts. For untrusted code, isolate the process, its network and its data.

## Reopen a stopped shared bookmark

If your bookmark points at a stopped project, leave the original tab open. Sign in to the machine that runs the project as the account that shared it. Run [`parcela bookmark`](/docs/cli#bookmark) in that terminal.

```sh
parcela bookmark shop.alice.example.com
```

Check the checkout and every host that will be shared. After you confirm and the worktree starts, reload the original tab to return to the same page. A visitor gets no start control, even with an approved browser. Keep the path, query and fragment in the original tab.

A hostname does not identify the checkout that originally held it. If the name changed hands before you opened the prompt, you will see its current registration. Cancel if the path or ID is unfamiliar. Changes to the target during confirmation invalidate the prompt.

The previous run must have stopped cleanly and used domain sharing only. The domains, port and browser approval policy must match this account’s [saved settings](/docs/cli#config). The command refuses sharing overrides from the environment. It also checks that the registered checkout and service names still match the launch configuration. Use a normal `parcela up` to review a different setup.

### Optional instructions at the front proxy

For Caddy, import `examples/shared-domain/Caddyfile` from the Parcela repository once at the top level. In a **dedicated wildcard site**, keep the existing TLS and network access policy. Replace only the reverse proxy directive with the following import, using the account’s port.

```caddyfile
import parcela_domain 127.0.0.1:1480
```

The snippet returns the same plain instructions and HTTP 503 for unknown and stopped names, including when the last upstream listener exits. It preserves application 404 and 502 responses. This assumes the new Parcela domain router on the upstream port. A gateway failure can also mean the proxy is down. The instructions never grant access to the project.

## Use a dedicated Tailscale node

For occasional device testing, use `--tailscale` without configuring a domain. It uses the system daemon by default. If you already operate a Tailscale daemon for your account, point Parcela to its Unix socket. The socket's immediate directory must belong to you and be private (mode 0700). Use the actual absolute path.

```sh
parcela config set sharing.tailscale_socket "$HOME/.local/state/my-tailnet/tailscaled.sock"
parcela sharing --tailscale
parcela up --detach --tailscale
```

Selecting a socket leaves sharing off until you request it. Parcela checks the daemon and records its node identity and DNS name. It refuses to restore a route through a different personal node. To switch back, stop the run and use `parcela config unset sharing.tailscale_socket`. Parcela does not create, authenticate or remove devices.

A separate node gives you a separate network identity. Check your tailnet grants for who can reach it. [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) uses one hostname across ports. Browser cookies can cross those ports. Use distinct domains for apps that need independent hostnames, and separate browser profiles or sites for different trust levels. [Tailscale HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates) can disclose the node name in public certificate logs.
