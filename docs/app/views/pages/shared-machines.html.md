# Shared machines

Two people can run Parcela on one computer if they trust each other and the programs each person runs. Give each account its own proxy port. Keep the default private state directories separate.

## Decide who can use the dashboard

Loopback is shared by the whole computer. A local program under another account can reach your apps and dashboard. It can read logs, open files exposed through the debug menu and start or stop your environments. A start can run project hooks as the account that owns the proxy.

Changing the port, disabling the badge or adding `--no-share` leaves that access in place. For separate trust boundaries, use separate machines or VMs with private networking. Keep the dashboard and backend ports inside each VM.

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

## Check the other ports and certificates

Each registry tracks its own backend ports. If both people run many services at once, the second account can reserve a different range for its own allocations with `parcela config set ports.backend 30000-30999`. Check fixed ports in project commands separately.

Use `parcela trust --print` to find the public CA certificate for the current account. To check an app without changing system trust, run the following from its checkout.

```sh
curl --cacert "$(parcela trust --print)" "$(parcela url)"
```

Discuss system trust with everyone who uses the machine before accepting a password prompt. Keep private keys and state directories in their owner's account.

If both people share domains, choose different [domain ports](/docs/cli#config) too. Coordinate LAN names and Tailscale Serve ports on the host. For a local run, `--no-share` overrides sharing defaults.
