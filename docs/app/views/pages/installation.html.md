# Install Parcela for a machine

One administrator installs the native build and enrolls each developer's existing login. After that, developers run Parcela as themselves. The installation owns HTTPS. The application runs with the permissions of the developer who started it.

**This is a Linux pilot.** Archives are unsigned. Use a clean test machine and a trusted build. A full macOS installation still needs verification.

![Both logins use the same HTTPS listener. Each account has its own user service and private state.](../diagrams/native-ownership.mmd)

## Check the machine

Use a Linux host with systemd and a filesystem that records directory creation times. Check which executable each login finds with `type -a parcela`. Check both loopback addresses for port 1443. An existing listener blocks installation.

If another version is already running, preserve its projects and data. Identify its active processes and any private sharing rules before arranging a maintenance window. The native installer can't import an old registry. The [retirement procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-cutover.md) covers a specific Linux 0.14 layout. Don't apply it to other versions.

## Build and verify an archive

Work as a regular user on the target platform. Start with a trusted source revision, a Rust toolchain and a C compiler. The [package instructions](https://github.com/lostcoords/parcela/blob/main/specs/native-package.md) list the Python, jj and cargo-about prerequisites.

```sh
cargo fetch --locked
archive=$(scripts/package-native)
scripts/package-native --verify "$archive" --extract-to target/inspect-native
target/inspect-native/parcela --version
```

The output directory must be new. Check the source revision in `provenance.json` and the hashes against your trusted build record. A checksum stored beside the archive can detect damage. Anyone able to replace both files could also change the checksum.

Stage the verified executable at `/opt/parcela/staging/parcela`. The administrator must own the file and every parent directory. Other accounts must have no write access to them. Check the staged digest again before running it with elevated privileges.

## Enroll developers

Replace `alice` and `bob` with participating local logins. Keep project deployment accounts out of the list. Run these commands as administrator. Read the plan before applying it.

```sh
/opt/parcela/staging/parcela install --account alice --account bob --plan
/opt/parcela/staging/parcela install --account alice --account bob
```

The plan lists both exact loopback sockets, the accounts and the service files. A new account shows a provisional path until installation assigns its permanent ID. The default port is 1443. To choose 443, supply `--port 443` to both commands. Both addresses must be free.

The installer places the executable in `/opt/parcela/bin` and links it from `/usr/local/bin`. It starts the HTTPS socket and two services under separate identities. The issuer signs local certificates. The edge accepts browser requests.

## Addresses without a port

Parcela uses port 1443 so that it never competes with another web server. If nothing else on this computer needs loopback port 443, Parcela can answer there as well. Local addresses then need no port. Review the plan and apply it as administrator.

```sh
/opt/parcela/staging/parcela install --https-443 true --plan
/opt/parcela/staging/parcela install --https-443 true
```

Port 1443 keeps working, so old links still open. Running apps use the new address at their next start. A sign-in from one port doesn't carry over to the other.

If Caddy, nginx or another program already uses 443, leave this off. The installer refuses the change and leaves that program alone. A server that listens on every address can also conflict if you install it later.

Omitting the option keeps the current setting. Use `--https-443 false` to give the port back. A policy file can set `local.https_443` to `true` or `false`. Read [how the shortcut selects your account](/docs/dashboard#reopen-the-local-dashboard).

## Check both logins

Record the CA fingerprint from the installation result. Ask each developer to sign in again and run the following commands.

```sh
type -a parcela
parcela --version
parcela --json doctor
```

Check `ready` and `next`. An old terminal or editor may still have the groups it inherited before enrollment. Check the output of `id -Gn` in that session. Open a new one before changing file permissions.

A new installation doesn't add the root CA to system trust. Each developer can [check the fingerprint and choose how to trust it](/docs/getting-started#open-the-https-address).

## Manage a policy file

To repeat an installation, store the intended policy in a separate administrator-owned file. Check the [policy schema](/schema/native/policy-v1.json). Let the installer manage the generated file in `/etc/parcela`.

```yaml
schema: 1
local:
  port: 1443
accounts:
  - login: alice
    max_runs: 4
  - login: bob
```

Use `parcela install --policy /etc/parcela-policy.yaml --plan`. After review, repeat the command without `--plan`. Omitting a login keeps its enrollment. To preview disabling Alice's enrollment, run `parcela install --disable alice --plan`. A disabled account keeps its private state locked. Explicit re-enrollment starts with an empty account.

The standard archive is local only. Boot activation, LAN sharing and a private network device each require an [optional build and policy](/docs/shared-machines). A project can't turn them on.

## Upgrade or remove Parcela

Preview an upgrade with the new, verified executable and `install --plan`. If a run blocks maintenance, the plan names its owner and returns an error. Have the owner stop that run before continuing. A port change also changes browser origins, so update bookmarks.

For removal, run `parcela uninstall --plan` as administrator. Check the paths and affected accounts. Then run `parcela uninstall`. It keeps account data. Removing trust is a [separate decision](/docs/cli#trust). Record the old CA fingerprint before removing the installation.
