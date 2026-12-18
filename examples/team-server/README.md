# One account for team-owned projects

For personal work, skip this setup. Run `parcela ui` as yourself. It starts
your local server and prints a private sign-in link. Use `parcela server` to
inspect it. To let a colleague try an app, [share its URL](../../docs/app/views/pages/shared-machines.html.md#choose-who-can-open-the-app).

If several developers already work as a trusted account such as `lostcoords`,
Parcela can run there too. Everyone who controls that account can run commands
against its projects and read its files. Use a dedicated `parcela` account when
you want team jobs to have a separate home, permissions and lifetime. Keep
reviewers out of the operator account.

## Prepare the account on Linux

The optional [local Ansible play](setup.yml) creates a locked system user and
group named `parcela`, with a private home at `/var/lib/parcela` and a
`/usr/sbin/nologin` shell. It refuses an unrelated login or an existing
unowned home. Review existing group memberships and local permissions before
reusing a service account. Run from a trusted checkout on the target host.

```sh
ansible-playbook -i localhost, examples/team-server/setup.yml --check --ask-become-pass
ansible-playbook -i localhost, examples/team-server/setup.yml --ask-become-pass
```

The play starts no processes and changes no network settings. Use the same
system installation of Parcela and Caddy as your personal accounts. Leave
sudo, Docker access, personal keys and developer environment variables out
of the service account.

## Check the local server

As an administrator, run the following from a trusted shell. Adjust the
system PATH for your installation. Choose a free port for this account
before the first start. Changing the port later moves a running server.

```sh
team_parcela() (
  cd / || exit 1
  sudo -u parcela -- /usr/bin/env -i HOME=/var/lib/parcela \
    PATH=/usr/local/bin:/usr/local/share/mise/shims:/usr/bin:/bin \
    parcela "$@"
)

team_parcela config set proxy.port 2443
team_parcela server start
team_parcela server
team_parcela server stop
```

Expect the `parcela` UID, state under `/var/lib/parcela`, and HTTPS on
loopback port 2443. This is an ordinary account server. No boot service,
remote login endpoint, Tailscale node or GitHub trigger is installed.
Do not hand out the dashboard link. A new account alone cannot isolate
untrusted pull requests. See the [team review design](../pr-review/team-previews.md).

## Test without touching host accounts

Run `scripts/check-team-account` on Linux with Ansible, Caddy, Rust,
user namespaces and subordinate UID/GID ranges. It tests a dry run, first
setup, repeat setup, server startup and shutdown, and refusal to change a
login account in a disposable namespace.
