# FAQ

## What does Parcela change on my machine?

Parcela stores its registry, logs, certificates, and environment data in a private state directory. The default is `~/.local/state/parcela`. Unix sockets live in a per-user temporary directory. [State locations](/docs/configuration#state-locations) lists the paths and overrides.

`parcela init` writes `parcela.yaml` in your checkout. Your configured commands and hooks can write other files or change external services.

Your account’s server starts on demand and runs Caddy on `127.0.0.1:1443` by default. Backends use loopback ports leased from 20000 through 29999, or the host's `ports.backend`. LAN and tailnet access require a sharing flag or a host setting from `parcela config`, and a LAN device must also be [approved](/docs/cli#devices). [Login startup](/docs/cli#autostart) is optional. Only [relay installation](/docs/cli#relay) adds a system service.

Other users on the same computer can reach your app and backend ports. Dashboard access requires a private link from `parcela ui`. See [Shared machines](/docs/shared-machines) for the limits of this protection.

Parcela sends anonymous command telemetry unless disabled. [Telemetry](/docs/telemetry) describes its fields and controls.

## What does trusting the certificate authority allow?

Caddy generates a local root certificate so browsers can accept Parcela's HTTPS URLs. Trust is added only by `parcela trust` or a first `up` in a terminal, behind the system password prompt.

The CA has no name constraints: Caddy's root sets only `CA:TRUE` with a path length of 1 and the certificate-signing key usage. Anyone who obtains its private key can issue certificates your system accepts for any hostname. The same holds for a phone or another computer that trusts it from `/_parcela/certificate` or `parcela trust --export`: whoever holds this machine's key could read and change that device's HTTPS traffic to any site. The key lives under the private state directory at `proxy/data/pki/authorities/local/root.key`. Keep that directory out of shared backups and dotfiles repositories.

Use `parcela trust` to add trust and `parcela trust --remove` to undo it, before deleting the state directory. A phone or tablet that trusts it from the LAN finds the removal steps for iPhone, iPad and Android on the same `/_parcela/certificate` page it installed from, on any `.local` name a run shares. Set `parcela config set trust false`, or `PARCELA_NO_TRUST=1` for one shell, to stop `up` from offering it.

## Why port 1443?

You can use port 1443 without `sudo` on macOS and Linux. If it's busy, [choose a free port](/docs/troubleshooting#the-proxy-port-is-busy). To drop the port from URLs, the optional [relay](/docs/cli#relay) forwards port 443 to your proxy. Installing it requires a system password. On a [shared machine](/docs/shared-machines), each account should use its own port.

## Why use .localhost names?

Names such as `signup-shop.localhost` identify an environment while keeping traffic on the local machine. Browsers treat `.localhost` specially, so no project DNS setup is needed. Other clients depend on their resolver. See [Clients and certificates](#clients-and-certificates).

## How is Parcela different from a hostname proxy?

Parcela runs a declared group of processes per checkout. That includes workers and databases alongside web servers, dependencies and readiness checks, setup hooks, environment data directories, and one stop command for the group. Caddy handles the HTTPS proxying.

## When is a container a better fit?

Use containers when you need isolated execution or exact runtime images. Parcela runs native commands as your user, so editors, debuggers, and file watchers use the local filesystem directly.

A `compose` service runs databases, search engines and other containers from your `docker-compose.yml`, at the versions it pins, with their own containers, volumes and loopback ports in every environment. A container that serves HTTP can get its own URL. See [Docker Compose](/docs/frameworks#docker-compose).

## How does it fit with coding agent tools?

An agent manager can create checkouts and run agents. Parcela runs the app inside each checkout. The embedded operating skill tells an agent how to select, inspect, start, and stop its own environment. See [Worktrees and agents](/docs/worktrees).

## Does each worktree get its own database?

Only when the configuration gives it one. Parcela separates processes, ports, URLs, and logs. A shared `.env` can still point every checkout at one database. [Keep environment data separate](/docs/frameworks#separate-data) covers SQLite, PostgreSQL, Redis, and uploads.

## Does it work on Windows or WSL?

Windows is unsupported. Parcela uses Unix sockets, process groups, and `flock`. WSL 2 is untested. A Windows browser would also need to reach the WSL listener and trust its CA.

## Is the configuration stable?

`parcela.yaml` requires `version: 1`. Missing or unsupported versions are rejected. Parcela is experimental, so the format may change. Breaking changes belong in the [changelog](https://github.com/lostcoords/parcela/blob/main/CHANGELOG.md).

## Why AGPL?

The project uses AGPL-3.0-only to keep improvements to Parcela available as source, including changes to hosted versions. See [COPYRIGHT](https://github.com/lostcoords/parcela/blob/main/COPYRIGHT) and [LICENSE](https://github.com/lostcoords/parcela/blob/main/LICENSE) for the terms. There is no contributor license agreement.


## Clients and certificates


### Name resolution

Browsers resolve `localhost` and every subdomain of it to loopback without asking DNS. curl 7.85.0 and later do the same. Other programs ask the system resolver:

- **macOS.** The system resolver answers any `*.localhost` with `::1` and `127.0.0.1`, as checked on macOS 26 with Python, Node, Ruby and Go. The proxy listens on 127.0.0.1 only, so a client must fall back from `::1`; common ones do.
- **Go's own resolver** does not resolve `*.localhost`: `lookup foo.localhost: no such host` on Go 1.27 with `GODEBUG=netdns=go`. On Linux, Go hands `*.localhost` to glibc only when `/etc/nsswitch.conf` lists `myhostname` or `resolve` for hosts and the binary has cgo. A `CGO_ENABLED=0` binary always uses its own.
- **Linux.** glibc resolves `*.localhost` only through systemd-resolved or [`nss-myhostname`](https://www.freedesktop.org/software/systemd/man/latest/nss-myhostname.html). Without them, add the names to `/etc/hosts`, or call the backend port.

For calls from the app itself, the backend port in `PARCELA_SERVICE_<NAME>_PORT` avoids the question.

### Certificate bundles

`parcela trust` adds Parcela's certificate authority to the system trust store. Programs with their own CA list do not see it. `parcela trust --print` prints the root certificate's path and changes nothing. It is in the state directory, by default `~/.local/state/parcela/proxy/data/pki/authorities/local/root.crt`, and exists once the proxy has started.

| Client | Variable | Effect |
|---|---|---|
| Node | `NODE_EXTRA_CA_CERTS` | Adds to Node's built-in list. Read at startup. |
| Node 22.19+, 24.6+ | `NODE_USE_SYSTEM_CA=1` | Also trusts the system store, so `parcela trust` is enough. Same as `--use-system-ca`. |
| Python `requests` | `REQUESTS_CA_BUNDLE` | Replaces certifi's bundle. |
| Python httpx | `SSL_CERT_FILE` | Replaces certifi's bundle. |
| Python `ssl`, `urllib` | `SSL_CERT_FILE` | Replaces OpenSSL's default file. |
| Ruby `Net::HTTP` | `SSL_CERT_FILE` | Replaces OpenSSL's default file. |
| Go | `SSL_CERT_FILE` | Replaces the default file on Linux. On macOS Go uses the system store, so `parcela trust` is enough; from Go 1.27, setting the variable there replaces the store too. |
| curl | `--cacert` | `curl --cacert "$(parcela trust --print)" "$(parcela url)"` |

A bundle containing only the local root omits the public roots used by other HTTPS calls, so create a combined bundle first:

```sh
mkdir -p ~/.local/share
cat "$(python3 -m certifi)" "$(parcela trust --print)" > ~/.local/share/dev-ca.pem
export REQUESTS_CA_BUNDLE=~/.local/share/dev-ca.pem
```

Export the variable in the shell that runs `parcela up`, since commands inherit it. To set it in `parcela.yaml` instead, build the path from the runtime directory, which sits in the same state directory:

```yaml
env:
  NODE_EXTRA_CA_CERTS: ${PARCELA_RUNTIME_DIR}/../../proxy/data/pki/authorities/local/root.crt
```

Inside a service, `parcela trust --print` does not see a `PARCELA_STATE_DIR` from your shell, because Parcela removes inherited `PARCELA_` variables. The path above follows any state directory.

The [Node CA options](https://nodejs.org/api/cli.html#node_extra_ca_certsfile) and [Go system certificate pool](https://pkg.go.dev/crypto/x509#SystemCertPool) describe the runtime-specific trust behavior.

## Upgrade Parcela

**Moving from 0.13 or earlier to 0.14 requires a short outage.** The account server now owns all Caddy updates. It refuses to take over while an older supervisor can still change routes.

1. In each account, run `parcela status`. Note the running HTTP checkouts and their sharing settings. Run `parcela down` in each of those checkouts. This keeps source and data. Leave worker-only environments alone.
2. Update the CLI with the original installation method below. With [shared mise](/docs/shared-machines#share-one-cli), the operator changes the pin once for the machine. If you already installed the new version, stop the affected runs before continuing.
3. Run `parcela server refresh` once per account. A stopped server stays stopped.
4. In each checkout you want back, run `parcela up --detach --no-share` for local access or review the intended flags with [`parcela sharing`](/docs/cli#sharing) before starting a shared run. Verify with `parcela status --current`.
5. Use `parcela ui` to sign in again. Pair LAN browsers again. Linux LAN sharing now needs a running Avahi daemon and `libavahi-client.so.3`.

Check the [changelog](https://github.com/lostcoords/parcela/blob/main/CHANGELOG.md) for other release-specific steps.

| Installation | Command |
| --- | --- |
| Shell installer | `parcela upgrade` |
| Homebrew | `brew upgrade parcela` |
| Cargo | `cargo install --git https://github.com/lostcoords/parcela --locked --force` |

For compatible upgrades, the proxy refresh briefly interrupts URLs while app processes keep running. See [upgrade](/docs/cli#upgrade) for nightly builds, update prompts and how to disable them.

## Remove Parcela

Save any data you need before removing state. A configured `hooks.teardown` can delete external data when `rm` runs.

1. Stop all environments.

   ```sh
   parcela down --all-projects
   ```

2. In each checkout whose teardown hook you want to run, run `parcela rm`. Add `--data` to delete its runtime directory too.
3. If you trusted the certificate authority, remove that trust before deleting its certificate.

   ```sh
   parcela trust --remove
   ```

4. If you installed the loopback relay or macOS redirect, run `parcela relay uninstall`. The Linux shared LAN relay serves multiple accounts. Only its operator should remove it with `parcela relay uninstall --shared-lan` after checking with those accounts. If you enabled autostart, run `parcela autostart disable`.
5. Stop the proxy.

   ```sh
   parcela server stop
   ```

6. Remove the binary with `brew uninstall parcela`, `cargo uninstall parcela`, or `rm ~/.local/bin/parcela`, matching your installation.
7. If you want to delete all retained environment data, delete the state directory. Its default is `~/.local/state/parcela`. Check any `--state-dir`, `PARCELA_STATE_DIR`, or `XDG_STATE_HOME` override first.
8. Remove the socket directory if it remains. It is `$(getconf DARWIN_USER_TEMP_DIR)parcela` on macOS or `/tmp/parcela-$(id -u)` on Linux.
9. Delete the host settings file, `~/.config/parcela/config.yaml`, or the one `XDG_CONFIG_HOME` or `PARCELA_CONFIG` names.

Remove `~/.local/bin/caddy` only if the installer added it and nothing else uses it. Data your commands created elsewhere remains until you remove it yourself.
