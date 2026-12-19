
# Troubleshooting

Check your account’s server, tools and current environment. A stopped server is normal before your first HTTP project.

```sh
parcela server
parcela doctor
parcela status --current
```

## The dashboard will not open

Run `parcela ui` as the user who owns the projects. Open the new link on that machine within five minutes. Each link works once and a server restart ends existing sessions. If the wrong projects appear, compare the UID, state directory and port from `parcela server` with the [account setup](/docs/shared-machines#share-one-cli).

## The GitHub inbox is empty

Check the numeric repository ID and [configured credentials](/docs/worktrees#reviewing-an-agents-pull-request). `parcela server inbox` uses the GitHub App. The dashboard uses the reviewer token if configured, even if that token has expired. Refresh the dashboard after changing credentials. A successful inbox fetch alone gives no permission to start a VM.

## The browser warns about the certificate

Your system does not trust Parcela's local certificate authority yet. Run `parcela trust` once, then restart the browser. For `curl`, pass `--cacert "$(parcela trust --print)"`. Don't use `curl -k`. It hides real certificate errors.

## The proxy port is busy

```text
parcela: port 1443 is already in use by Python (pid 57668); choose another with `parcela config set proxy.port N`
```

Run `parcela doctor` to see which setting selected the port. If another process owns it, the suggested `parcela config set proxy.port` command uses a port that was free during the check. Doctor leaves the listener and your settings alone. Apply the command in the account that needs a new port, then run `parcela doctor` again. See [Shared machines](/docs/shared-machines) for two accounts and a shared domain.

## Local HTTPS works but the shared domain is unavailable

Run `parcela status --current` and `parcela doctor`. If another listener took the domain port during startup, Parcela keeps local HTTPS working and retries the domain automatically. The JSON field `live.unavailable_domains` lists each affected domain and its port. A run waiting for that port can start sharing again. Use `parcela restart --detach --no-share` to keep it local.

For an HTTP bridge, choose a free port and update the [front proxy](/docs/shared-machines#route-a-shared-domain). With a [Tailscale Service](/docs/shared-machines#use-a-tailscale-service), ask the operator to verify the binding, TCP forward and grants. If the URL appears in `shared` and still fails, check the front proxy's hostname and upstream port, DNS and certificate separately.

## `up` times out

```text
parcela: not ready after 60s: web: GET /up returned 404
```

With `--detach`, the same message comes from the background owner, under the last lines of its log:

```text
parcela: last lines of /Users/you/.local/state/parcela/environments/<id>/log/owner.log:
  web | Listening on http://127.0.0.1:3000
  parcela: not ready after 60s: web: GET /up returned 404
parcela: services stopped before they were ready; full log: /Users/you/.local/state/parcela/environments/<id>/log/owner.log
```

The message says what each service did instead: `nothing listens on its $PORT`, a status code, or that another process holds the port. Check the service configuration:

- Pass `$PORT` to the server command.
- Bind to `127.0.0.1`.
- Set `http.healthcheck` to a path that returns 2xx.

`parcela logs web` shows the service's own output, also after the environment stopped.

## A hook failed

```text
parcela: hooks.setup failed with exit code 1; its output is above
```

The setup or prestart command exited nonzero, so no other service started and the environment stopped. Its output is printed above the error, prefixed with `setup |`, and `parcela logs setup` shows it again. Fix the cause and run `parcela up` again. A setup that failed runs again on the next `up`. `parcela up --setup` reruns one that already succeeded.

If the hook works from your shell but fails from the dashboard, for example with a gem or package missing for an older Ruby or Node, its processes got the tool versions of the shell that started the proxy. Set [`env.command`](/docs/cli#tool-versions), or run `parcela server restart` from a shell in the checkout.

## The URL answers 503

The environment is registered but not running, or it is still starting. In a browser, the name shows the environment's state with a Start or Restart button instead. Run `parcela status --current`. If it says `stopped`, run `parcela up --detach`.

## Another device cannot open a shared URL

Check the app, the route and the receiving device separately. Run `parcela status --current` and `parcela doctor`. If you have jq, inspect the [route report](/docs/cli#status) for each service.

```sh
parcela --json status --current | jq '.live.endpoints[]?.routes[]?'
```

A ready app can have an unavailable route. For `binding_changed`, check the assigned Service and account settings before restarting. For `renewal_pending`, have the operator verify the new chain and key before the loaded certificate expires. If the route is published, open the exact URL from the intended client. A local check cannot test that client’s network policy.

- **A `.local` name does not resolve.** The device must be on the same network, and some guest or office Wi-Fi blocks mDNS. After the laptop changes networks, run `parcela restart --detach --lan`.
- **The page says the host is not allowed.** The dev server refuses the shared name. Add `PARCELA_SHARE_HOSTS` to its allowed hosts, as shown in [the sharing guide](/docs/worktrees#let-the-dev-server-accept-the-names).
- **`--tailscale` refuses to start.** Check the CLI, the connection to the chosen daemon, MagicDNS and HTTPS certificates. The client must support `unix:` targets. After changing nodes, verify the new audience before restarting with explicit flags. If the proxy protocol is out of date, stop old Serve runs and use `parcela server refresh`.

## The dev server rejects the host

Rails, Django and Vite accept `*.localhost` names in development by default, but not the `.local`, tailnet and domain names of `--lan`, `--tailscale` and `--domain`, nor any name once you set an allow list yourself. Add the names from `PARCELA_SHARE_HOSTS`, or derive them from `PARCELA_URL`. [Configure frameworks](/docs/frameworks#framework-settings) shows the setting for each framework.

## Safari searches instead of opening the URL

Type the scheme: `https://shop.localhost:1443`. Without it, Safari may treat `shop.localhost:1443` as a search.

## A preview name is taken

```text
parcela: preview name signup is already used by /Users/you/code/signup; choose another with --name <name>
```

Another checkout owns that name. Start this one with another name: `parcela up --name signup-2`. To free the name, stop the other checkout and run `parcela rm` in it.

## A checkout keeps its old name

Parcela remembers a checkout's name after the first `up`. Changing `project` in `parcela.yaml` changes the names `up` would give it, so `up` refuses until the old registration is gone:

```text
parcela: parcela.yaml now gives this checkout shop.localhost, but it was started as app.localhost; stop it with `parcela down`, forget the old one with `parcela rm`, then run `parcela up`
```

`down`, `rm`, `status`, `logs` and `url` keep working on the old registration from the checkout. To rename it, run `parcela down`, `parcela rm`, then `parcela up --name NEW`. Read any teardown hook before `rm`, because it can delete external data. The new registration gets a new runtime directory. Move retained data yourself if needed.

## `logs` has nothing to show

```text
parcela: no logs yet; run parcela up first
```

`logs` reads what the latest run's processes wrote, so it works while the environment runs and after it stops, until the next `up`. A checkout that never started has none. Parcela's own messages from a detached start are in `log/owner.log` in the environment's runtime directory.

## The proxy is from another Parcela version

```text
parcela: the running proxy is from Parcela <old>, older than this <new>; run `parcela server restart` to update it
```

When upgrading from 0.13 or earlier to 0.14, [stop older HTTP environments before refreshing](/docs/faq#upgrade-parcela). A forced restart cannot migrate their supervisors.

For a compatible upgrade, inspect the running version with `parcela server`. Run `parcela server refresh` to update an older proxy. Check `parcela status --current` in each checkout, then run `parcela ui` for a fresh private sign-in link. Existing apps keep their previous owner until restarted. Use `parcela restart --detach` to move an app to the new owner when ready, repeating any sharing flags you still need. Keep the account’s state directory and CA in place.

If automatic refresh fails, Parcela prints the reason. Check that Caddy 2 is available on PATH. Missing prerequisites leave the working proxy alone; unknown or unverifiable ownership is never taken over. `parcela server restart` remains available for an explicit restart.

If the proxy is newer than your CLI, check `type -a parcela`. A personal copy can shadow a newer shared installation. [Upgrade through the same installation method](/docs/faq#upgrade-parcela).

## The state is `interrupted` or `unknown`

Check `parcela status --current` for the diagnostic. If a stop command failed, correct it and run `parcela down` again. An empty process list can still leave a stop command outstanding. Snapshot and restore require a completed stop.

After an owner crash, `parcela up --detach` can take control of surviving services. If the run was shutting down, finish with `parcela down` before starting again.

If `down` says `shutdown incomplete: a process did not exit`, a process outlived the shutdown timeout. Run `parcela down` again: it stops whatever is left, by the process identity Parcela recorded.

Don't kill processes by PID or delete files in the state directory to fix this. Parcela refuses to act when it cannot prove which processes it started, and it keeps the record so nothing is lost.

## Something else

Run `parcela status --current --json` and read its `diagnostic` field. Review the output and matching `owner.log` for secrets or private paths before including them in a [bug report](https://github.com/lostcoords/parcela/issues).
