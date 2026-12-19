# Shared machines

Install the CLI once. Each Linux or macOS user can run `parcela ui` or start a web project to launch their own local server. Give each user a [free HTTPS port](#pick-one-port-per-account). You need no additional user, hosted account or system-wide Parcela daemon.

| Scope | What runs there | When it starts |
| --- | --- | --- |
| Machine | A shared CLI installation. An optional front proxy handles shared domains. | The operator installs the CLI and manages any front proxy separately. |
| OS user | One Parcela server, its Caddy instance and private dashboard | On demand for `parcela ui`, HTTP environments or `parcela server start` |
| Checkout | A supervisor for the project’s services and hooks | When you start that environment |

App ports on loopback are reachable by other local users. Use this arrangement with trusted colleagues. For untrusted project code, use a separate machine or a VM with private networking.

## Share one CLI

Keep the executable read-only for ordinary users. On a machine managed with mise, pin the release in the system configuration and update it there. Parcela skips automatic updates for mise installations. Before upgrading a shared CLI, coordinate [the 0.14 migration](/docs/faq#upgrade-parcela) with every account running HTTP services.

Check each account’s shell. A personal copy in `~/.local/bin` can take precedence over the system installation.

```sh
type -a parcela caddy
parcela --version
parcela server
```

`parcela server` prints this user’s status and exits with code 1 if the server is stopped or unhealthy. It starts nothing. Keep settings in each user’s `~/.config/parcela/config.yaml` and leave the registry, logs and certificates in their own `~/.local/state/parcela/`. A [server refresh](/docs/cli#server) briefly interrupts routing and signs browsers out.

The standard installer looks for a supported Caddy and installs one if needed. On managed machines, set `proxy.caddy` to the shared executable’s absolute path if a personal copy comes first. Restart that account’s server to apply it. The operator’s front Caddy has a separate configuration.

## Decide who can use the dashboard

Run `parcela ui` as the account that owns the proxy and open the private link in that account's browser profile. Use a trusted HTTPS connection. The link works once, expires after five minutes and replaces any unused link. Keep it out of chat, screenshots and logs. The dashboard session lasts up to 12 hours and ends when the proxy restarts.

An unsigned browser can load the sign-in page. It needs a session to see the inventory, approve devices, read logs or start and stop environments. To use the debug menu in a local app, choose **Allow access** and confirm the hostname on the signed-in dashboard. Approve only trusted apps. Scripts on that origin can then control the project's environments and see logs and opened files.

Give a colleague the [app URL](/docs/worktrees#share-with-another-device). Anyone who can run the CLI as your user can already control your projects and run their code. Keep dashboard access for people you trust with those permissions.

## Who runs a pull request review?

Use your own account for manual reviews. The [GitHub inbox](/docs/worktrees#reviewing-an-agents-pull-request) and any [offline VM previews](/docs/worktrees#capture-an-offline-pr-preview) belong to that account. Creating or approving a PR on GitHub starts nothing on the host.

For team-owned work, choose **one** account. If your team already shares a trusted development account, you can use it. For unattended work on Linux, the [Ansible example](https://github.com/lostcoords/parcela/tree/main/examples/team-server) prepares a dedicated non-login `parcela` account instead. It creates a private home and starts no services. Give it its own port and keep personal credentials out of it.

For a private team repository, the experimental [team viewer](https://github.com/lostcoords/parcela/blob/main/examples/pr-review/team-previews.md) on Linux x86-64 runs separately with `parcela server reviews --config FILE`. Route only the configured viewer origin to its private socket and preserve the original Host. Each reviewer signs in with GitHub. Keep the local Parcela dashboard private. An operator must separately configure the GitHub App, trusted guest image and network access.

### Team review workflow

Use the [operator guide](https://github.com/lostcoords/parcela/blob/main/examples/pr-review/team-previews.md) to provision one private repository, a GitHub App for sign-in, an offline image and a private HTTPS origin. The viewer polls GitHub once a minute. It runs separately from personal apps, with capacity for one or two concurrent previews.

1. **Reviewer.** Sign in with GitHub. Review and approve the exact commit on GitHub. The allowed reviewer must have Maintain or Admin access and be distinct from the allowed author. Only non-draft PRs from the same repository into its default branch qualify.
2. **Launch.** Choose **Inspect approval** and compare the base, commit, source and guest image. Confirm **Launch offline VM** within 60 seconds. Each VM runs the app and browser together without external networking. The initiating browser alone controls the guest. Opening a link, commenting or approving on GitHub never starts a VM by itself.
3. **Observer.** Sign in, open the PR and choose **Request access**. The reviewer can approve or deny that browser in **Access requests**. One approved observer can see frames from that run. The observer can withdraw a pending request. The reviewer can remove an observer without stopping the VM.
4. **Finish.** Choose **Stop VM**. The VM also expires after 60 seconds idle or five minutes total. A changed revision or loss of authorization ends access on detection. Never enter secrets in the guest.

Optional GitHub Checks report status on the commit. A separate Checks writer can include a viewer link only with `publish_links` enabled. Recipients still have to sign in. For continued work on a trusted change, [create a worktree](/docs/worktrees#run-several-agents-at-once). The review VM is disposable.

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

A local relay forwards to one account. A shared LAN relay selects the account from the TLS server name. For a custom domain, choose either a shared proxy that reads the hostname or a dedicated Tailscale Service IP for each account. Use distinct listener addresses. A wildcard bind on port 443 can conflict with all of them.

| Browser address | First listener | Next hop |
| --- | --- | --- |
| `https://shop.localhost:1443` | The first user’s Caddy on loopback | The app |
| `https://shop.localhost:2443` | The second user’s Caddy on loopback | The other app |
| `https://shop.localhost` | Optional loopback relay on 443 | One chosen user’s HTTPS port |
| `https://shop-alice.local` | Optional Linux shared LAN relay on the LAN address, port 443 | Alice’s private socket, then her Caddy handles TLS |
| `https://shop.alice.example.com` | Alice’s Tailscale Service IP, port 443 | Encrypted TCP to Alice’s Caddy on loopback, for example port 24443 |
| `https://shop.alice.example.com` | A separate front proxy on the tailnet IP, port 443 | The selected user’s loopback HTTP port |

## Check the other ports and certificates

Each registry tracks its own backend ports. If both people run many services at once, the second account can reserve a different range for its own allocations with `parcela config set ports.backend 30000-30999`. Check fixed ports in project commands separately.

Use `parcela trust --print` to find the public CA certificate for the current account. To check an app without changing system trust, run the following from its checkout.

```sh
curl --cacert "$(parcela trust --print)" "$(parcela url)"
```

Discuss system trust with everyone who uses the machine before accepting a password prompt. Keep private keys and state directories in their owner's account.

## Choose who can open the app

The front proxy or Tailscale Service grant decides who can reach a domain. Once through, visitors can use the app, including any writes the app permits. The shared widget has read-only controls. A visitor gets no dashboard session.

To require your approval for each browser on each domain host, run these commands in the account that owns the environment. A plain restart keeps the active domains and applies the stricter gate.

```sh
parcela config set sharing.pair_domains true
parcela restart --detach
parcela devices
```

Have the visitor open the page. Check the ID on their waiting screen with them before running `parcela devices approve ID`. Use `parcela devices deny ID` to decline a request or `parcela devices revoke ID` to remove existing access. Pending requests expire after 15 minutes. The browser can ask again by opening the link. Approval lasts up to 12 hours and ends when the environment restarts. API calls without approval receive a 403. Use application authentication for accounts and permissions inside the app.

Pairing applies to domain routes only. A LAN share has its own approval. Direct backend ports, local URLs and Tailscale Serve bypass domain approval. Use `parcela restart --detach --no-share` to withdraw all shared URLs for this run.

## Use a Tailscale Service

For a temporary link, use `parcela up --detach --tailscale`. This uses the node’s hostname and a free HTTPS port. For stable names like `shop.alice.example.com` and `gallery-shop.alice.example.com`, enroll one [Tailscale Service](https://tailscale.com/docs/features/tailscale-services) for Alice. All her published domains on this Service share a network audience. Give Bob his own Service and grant.

### Operator setup

1. Define the Service for TCP 443, authorize the host and grant access only to the intended viewers. Point the DNS-only wildcard `*.alice.example.com` at the Service IP.
2. Configure [raw TCP forwarding](https://tailscale.com/docs/reference/tailscale-cli/serve) to `127.0.0.1:24443`. The account’s Caddy terminates TLS. Never forward to the local dashboard port. Use a different port for each account.
3. Issue a publicly trusted certificate for exactly `*.alice.example.com`. Keep DNS credentials with the operator. Deliver a PEM chain and matching unencrypted key. Use a private primary group for Alice alone. Root owns each file and its parent directories. Use real paths without symlinks, no group or other write permissions, and mode `0640` for the key with Alice’s private group.
4. Place the following binding in `/etc/parcela/services/alice.json`, using Alice’s actual UID and assigned values. Automate certificate renewal and verify it from an allowed client.

```json
{
  "version": 1,
  "uid": 1001,
  "service": "svc:parcela-alice",
  "domain": "alice.example.com",
  "tls_port": 24443,
  "certificate": "/etc/parcela/certs/alice/fullchain.pem",
  "private_key": "/etc/parcela/certs/alice/key.pem"
}
```

### Publish via the Service

For an existing bridge, stop its shares and remove the old wildcard handler before switching. Clear `sharing.domain_port` and any conflicting defaults. Run the following as Alice.

```sh
parcela config set sharing.service /etc/parcela/services/alice.json
parcela config set sharing.pair_domains true
parcela sharing --domain alice.example.com
parcela up --detach --domain alice.example.com
```

The binding alone enables no sharing. This mode supports one suffix and one label per endpoint. For nested tenants use a front proxy. The operator's Service and wildcard stay in place after `down`. A local status check cannot prove remote reachability. Verify an allowed client, a denied client and the retired IP before relying on new grants.

## Share on the LAN

Linux LAN publication requires Avahi and `libavahi-client.so.3`. On macOS, Parcela uses Bonjour. Use `parcela config set sharing.lan_alias alice` to distinguish `shop-alice.local` from Bob’s `shop-bob.local`. Start with `parcela up --detach --lan`. Use `--lan-ip` to select a private address. Direct LAN sharing uses your account's HTTPS port. Each browser needs approval. Existing hostname-only grants require pairing again. Verify the CA fingerprint independently before trusting a device certificate.

For portless LAN on Linux with systemd, an administrator can install a shared TLS dispatcher. Replace the interface, address, aliases and UIDs with real assignments. Use unique aliases of up to 20 lowercase ASCII letters or digits, starting with a letter. Save this example as a root-owned, readable `/etc/parcela/lan.json` under protected directories.

```json
{
  "version": 1,
  "interface": "enp1s0",
  "address": "192.168.1.40",
  "accounts": [
    { "uid": 1001, "alias": "alice" },
    { "uid": 1002, "alias": "bob" }
  ]
}
```

The operator runs `parcela relay install --shared-lan /etc/parcela/lan.json`. Check `parcela relay status`. This installs a separate unprivileged dispatcher and systemd listener on the chosen LAN address at TCP 443. Each account keeps its own TLS keys. Reinstall when updating the dispatcher binary. Remove it separately with `parcela relay uninstall --shared-lan`.

With the alias already set, each account opts in with `parcela config set sharing.lan_relay true`. Restart the intended run with `parcela restart --detach --lan`. If the relay is unavailable, Parcela does not open a different LAN port. A machine without this relay can use the explicit port. The macOS `relay install --lan` redirect still serves one account.

## Route a shared domain

Configure DNS and certificates once per wildcard. New worktrees need no DNS changes. If only Alice shares apps, one zone such as `*.dev.example.com` is enough. If Alice and Bob both want to publish `shop`, use two zones.

| Account | Primary | Review worktree | Domain listener |
| --- | --- | --- | --- |
| Alice | `shop.alice.example.com` | `review-shop.alice.example.com` | `127.0.0.1:1480` |
| Bob | `shop.bob.example.com` | `review-shop.bob.example.com` | `127.0.0.1:1481` |

### Set up the machine once

1. In DNS, point `*.alice.example.com` and `*.bob.example.com` at the front proxy’s reachable address, for example the machine’s tailnet IP. Make sure clients can resolve the names.
2. Configure the front proxy to terminate HTTPS for both wildcards. A certificate for `*.example.com` alone cannot cover `shop.alice.example.com`. Bind the listener to the intended interface and restrict access.
3. Send each wildcard to its account's loopback **HTTP** port, preserving the original Host header. The account’s Caddy selects the worktree and service from that header.

Parcela handles step 3 on the receiving side. DNS, public certificates and the front proxy stay under the operator’s control.

```mermaid
flowchart LR
    Phone["Authorized browser"] -->|"HTTPS 443"| Front["Operator's Caddy on tailnet IP"]
    Front -->|"*.alice.example.com"| First["Alice’s Caddy · HTTP 127.0.0.1:1480"]
    Front -->|"*.bob.example.com"| Second["Bob’s Caddy · HTTP 127.0.0.1:1481"]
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

### Publish a checkout

Each account uses its assigned zone. Alice can use `parcela up --detach --domain alice.example.com`. Bob runs the following in his own checkout.

```sh
parcela sharing --domain bob.example.com --domain-port 1481
parcela up --detach --domain bob.example.com --domain-port 1481
```

For regular use, Bob can save the domain with `parcela config add sharing.domains bob.example.com` and then `parcela config set sharing.domain_port 1481`. This applies to **all primary projects** in his account. Previews still need a sharing flag unless he enables `sharing.previews`. For a private run, use `--no-share`.

For each published service, Parcela adds a route after readiness checks pass. `parcela down` withdraws that route. DNS and the front proxy stay in place. A free loopback port can be claimed by another local user, so restrict access at the front proxy too. See [domain troubleshooting](/docs/troubleshooting#local-https-works-but-the-shared-domain-is-unavailable) for missing routes.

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

[Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) can replace the front proxy for links under the node’s tailnet DNS name. A separate node gives each account its own address. For custom wildcard domains you still need DNS, a matching certificate and a listener that handles HTTPS. A TCP redirect alone cannot select an account by hostname on a shared IP.

For occasional device testing, use `--tailscale` without configuring a domain. It uses the system daemon by default. If you already operate a Tailscale daemon for your account, point Parcela to its Unix socket. The socket's immediate directory must belong to you and be private (mode 0700). Use the actual absolute path.

```sh
parcela config set sharing.tailscale_socket "$HOME/.local/state/my-tailnet/tailscaled.sock"
parcela sharing --tailscale
parcela up --detach --tailscale
```

Selecting a socket leaves sharing off until you request it. Parcela checks the daemon and records its node identity and DNS name. It refuses to restore a route through a different personal node. To switch back, stop the run and use `parcela config unset sharing.tailscale_socket`. Parcela does not create, authenticate or remove devices.

A separate node gives you a separate network identity. Check your tailnet grants for who can reach it. [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) uses one hostname across ports. Browser cookies can cross those ports. Use distinct domains for apps that need independent hostnames, and separate browser profiles or sites for different trust levels. [Tailscale HTTPS certificates](https://tailscale.com/docs/how-to/set-up-https-certificates) can disclose the node name in public certificate logs.
