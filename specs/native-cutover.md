# Retiring a v0.14 account on Linux

**Candidate exercise only. The release gate remains closed.** The [clean installation design](native-ingress.md#clean-installation) requires an approved window for each machine and account. [N11](native-ingress-contract.md) also covers new installation, upgrades and uninstall. See the [separate lifecycle tests](native-lifecycle-evidence.md).

[retire-v014](../scripts/retire-v014) is a standalone maintenance file for the published Linux x86-64 v0.14.0 executable, its fresh schema 4 registry and the default account paths. It has no connection to normal startup or the installer. It never calls a discovered executable, loads old account settings into Parcela, starts or stops a process, installs a service or changes trust. There is no import, automatic backup or rollback.

## Before any reset

| Who | Required evidence | What that permits during the approved window |
| --- | --- | --- |
| Administrator | Verify the release, maintenance file and intended new artifact independently. Identify the machine, explicit logins, UIDs, homes, exact old launches, unit fragments, overrides, activation links, process owners and listeners. | Supply a read-only, administrator-owned copy of the maintenance file outside both installations. Stage the candidate separately. Keep new enrollment on hold. |
| Each account owner | Match the passwd home, old executable, settings path, registry, workspaces, checkout paths, application data and credentials to independent records. Check shell resolution, login services, active runs and any custom XDG or Parcela overrides. | Inventory only the named account. Treat the report as private. Keep the mapping of sources, old IDs and retained data paths available to the owner after the registry is gone. |
| Account owner and administrator | Agree which exact processes and handlers belong to this account. Review shutdown hooks and dependencies. Verify the old Caddy belongs to this account, including its launcher, storage and sockets. | Quiesce these runs and retire the proven launch points as described below. A filename, PID or matching port alone proves no ownership. |

Stop if the provenance is unclear. Custom roots, other versions, a missing registry with disposable files still present, a mixed registry, unmanaged service managers, live sharing or unrelated data among generated files require separate investigation. Do not bypass a refusal by deleting a marker, changing ownership or disabling permission checks. Avoid running any old command from the scanned home, executing an unreviewed unit, or invoking project code to inspect a checkout.

## Inventory and shutdown

Use the account's own login with Python 3.11 or later including SQLite deserialization. For example, Alice runs the following command from a trusted directory. Replace the example home and staging locations with independently verified paths.

```sh
/usr/bin/python3 -I -S /opt/parcela-maintenance/retire-v014 --home /home/alice
```

This read-only inventory previews removal, retained paths, proposed retention notices, account identity, workspace status, registered hosts, active port reservations and the public old CA's SHA-256 DER fingerprint when available. It checks specific relay and autostart locations. The inventory can return a nonzero status while a run, job or unreviewed file remains. An unsafe path or invalid record stops inspection. No approval digest is issued on a blocker.

1. The owner inspects the manager's loaded definition and disk copy of `~/.config/systemd/user/parcela-autostart.service`, including `default.target.wants` and any drop-ins. Verify the expected oneshot command, executable, state path and environment against the original setup. Only after proof, disable this exact user unit, verify it is inactive, remove only its proven file and link and reload the user manager.
2. Through the separately verified v0.14 installation, the owner uses `down` on each approved run followed by `server stop`. Keep other sessions and writers out until retirement finishes. Verify processes and listeners have gone. Resolve any abandoned processes, stale locks or still-published routes separately. Never signal a process by name.
3. The administrator checks the loaded and on-disk systemd definitions for the `parcela-http` and `parcela-https` socket and service pairs. The [legacy relay](../src/proxy/relay.rs) binds a specific loopback port and runs `systemd-socket-proxyd` under the verified login to its exact old destination. Match unit ownership, command, overrides and socket activation links. Only after proof, disable and stop that socket, stop its relay service, remove only the verified files and links, reload systemd and check the listener is gone. Recheck each remaining step after interruption. The new installation also uses `parcela-https.socket`. Never apply legacy cleanup after new enrollment.
4. The administrator separately verifies any shared executable, package ownership and all users of it before retiring it through its original package or installation procedure. Leave other Caddy servers, sites and listeners, host Tailscale identity and DNS alone. Recheck CLI resolution in each account.

## Review and apply as the owner

The helper examines only named paths beneath the approved home, the known systemd paths and kernel socket and mount metadata. It reads the registry into memory. It never follows a checkout path or enumerates the contents of project data, snapshots or integration credential directories. It reads the public old CA certificate in Caddy storage.

* Eligible files include the matching `~/.local/bin/parcela`, recognized generated records under `~/.local/state/parcela/proxy` and `~/.local/state/parcela/environments`, the reviewed settings file and the old registry containing reservations and sessions. Confirm every proposed removal. A matching generated layout alone cannot establish provenance.
* Retained paths include worktrees, runtime data, snapshots, Caddy data and keys, logs, locks and the private empty setup marker. Account credentials, integration keys, external databases and volumes require their own custody review. Verify the mapping before starting any fresh project or permitting setup.
* Inspect `retention.create` and `retention.notices`. Match every old checkout to its project ID, recorded directory identity, source path and data directory. A registered checkout that never ran still gets a notice for its reserved location. The preview includes the destination and digest for every notice. No directory, lock or notice is created during preview.
* Review the exact contents of every proposed JSON file **listed for removal** and `~/.config/parcela/config.yaml` if present. Prove that the commands, hosts, handlers, ports and credentials match the old installation and are disposable. Inspect privately. Stop on mixed or ambiguous data. The utility does not parse account settings. An extra Caddy server, a nonempty device list or a mismatched launch record requires separate investigation even if a checksum was supplied.

For each reviewed file, independently obtain its SHA-256 from a trusted tool after checking the path components and ownership. Pair the absolute path with the checksum using `--reviewed PATH SHA256`. The following shell example starts the list with two files. Append each additional verified JSON path and checksum before requesting the approval digest.

```sh
set -- --home /home/alice
set -- "$@" --reviewed /home/alice/.config/parcela/config.yaml "$settings_sha256"
set -- "$@" --reviewed /home/alice/.local/state/parcela/proxy/caddy.json "$caddy_sha256"
# Repeat for each other reviewed record. Omit files that are absent.
/usr/bin/python3 -I -S /opt/parcela-maintenance/retire-v014 "$@"
```

Inspect the resulting plan before entering its digest in a separate invocation. Never pipe an inventory into the apply command.

```sh
/usr/bin/python3 -I -S /opt/parcela-maintenance/retire-v014 "$@" --apply "$reviewed_plan_digest"
```

### What apply writes

Apply recomputes the entire plan, including the notice digests and destination identities. With the application and proxy locks held, it secures the owner's `~/.local/share/parcela/resources` directory (0700) and acquires `inventory.lock`. Existing `.local` and `share` directories must belong to the owner and prohibit writes by other users. The `parcela` directory must also be private. Resolve an unrelated or mixed inventory separately.

An old `parcela rm --data` can leave snapshots after the last checkout registration is gone. The inventory compares snapshot project names with registered project IDs. Any unmatched name blocks approval. Review the corresponding storage independently and preserve it. The helper never opens snapshot contents or invents a checkout identity.

Before removing **any** old file, the helper publishes one private file (0600) per registered checkout named `<sha256>.retained`. The filename hashes the exact JSON bytes. Only schema version 1, project ID, recorded checkout identity, original source path and original data path go in the file. A notice grants no rights to read the old storage. No bearer material, commands or application data are imported.

Publication needs Linux anonymous temporary files (`O_TMPFILE`), links from the process's own file descriptors and directory sync support. The helper syncs complete notice contents before linking without replacement. It syncs each parent and checks the final lock, directory and file identities. An already published file must be a private, owner-held regular file with one link and exactly the expected bytes. Any conflict stops removal. It then unlinks old files individually and syncs each parent directory. The registry goes last. Keep exclusive maintenance access throughout. The review digest grants no additional OS authority.

After any error or interruption **run inventory again**, verify remaining items and obtain a new digest. Compare each notice against the reviewed digest before proceeding. Verify the final empty removal list and all retained data. Existing exact notices stay in place during recovery. Repeat separately as each owner. No command here scans all home directories.

## Separate decisions

Only after every account and shared path is accounted for can the administrator preview and authorize a [fresh installation](native-installation.md). Start with local HTTPS. Verify new workspace and issuer identities, no old credentials or automatic setup, retired endpoints unreachable and unrelated listeners still live.

On a matching checkout, expect `retained_data` before setup. Follow the [owner review procedure](native-installation.md#inspect-retained-storage-before-setup). Choosing **Use empty data** reserves a new data directory and leaves setup for an explicit later start. Any new match before setup requires a fresh review. Choose **Keep workspace data** only after inspecting the existing directory. Do not delete the notice to bypass review.

Any trust change requires separate confirmation of the exact certificate and trust store, including independent browser stores. Old key custody, remote handlers, device enrollment, DNS, cookie boundaries and Tower sharing require their own approvals and tests. This procedure gives no authority to modify the Mac, Tower or any live tailnet.

## Reproduce the isolated test

Run [check-native-cutover-vm](../scripts/check-native-cutover-vm) as a regular user with the [Arch KVM prerequisites](native-installation.md#reproduce-the-linux-check). Supply the verified extracted v0.14 executable and signed Arch inputs with adjacent signatures.

```sh
scripts/check-native-cutover-vm "$reference/parcela" "$bootstrap" "$python" "$sudo" "$lsof" "$openssl"
```

The [reference archive checksum](../.github/workflows/check.yml) and pinned executable digest are integrity checks. They supply no independent publisher signature. The harness authenticates the Arch package signatures. It places the old executable and Caddy outside the candidate's search path, boots a RAM-only guest with no NIC or host mounts, and checks named results.

The guest uses v0.14 to install Alice’s login unit and both loopback relays. It allows the setup shell through sudo only during relay installation, before Alice runs a project. A fresh user manager starts the login unit. Requests to ports 80 and 443 activate both proxy services.

The guest maintenance process exits after each disable, stop and file removal. Its successor checks the remaining files, activation links, loaded definitions and process owners before taking another step. The test requires the candidate to refuse the occupied unit name and checks that the fresh socket activates the native edge. Only the guest fixture performs these retirement steps. Neither the inventory nor the installer removes legacy jobs.

For the installed dashboard checks, allow 6 GiB of guest RAM. The [browser runtime](../scripts/live/native-browser-runtime.sh) stages root-owned Chromium, Brave, Node, NSS tools, libraries and a font. It uses the npm cache for [the pinned Playwright fixture](../tests/fixtures/hmr/package-lock.json). Seed that cache beforehand with `npm ci --ignore-scripts` in `tests/fixtures/hmr`. The VM build runs npm offline. Each guest account uses a new browser profile with the guest CA in its private NSS databases. Neither system trust store changes.

```sh
scripts/check-native-cutover-vm --browsers "$reference/parcela" "$bootstrap" "$python" "$sudo" "$lsof" "$openssl"
```

### Observed on 20 December 2026

The default run passed 15 groups. A second run with `--browsers` passed all 17. Both used a release-profile native build, the checksum-verified v0.14.0 Linux binary and Caddy 2.11.9. The isolated Arch x86-64 guests ran kernel 7.2.11-arch1-1 and systemd 262.2.

* Two Linux accounts served real v0.14 applications over TLS. Both ran setup and one launched a timed preview. Their public CA fingerprints, live workspace and port records, locks, and stopped states were checked. The release made real SQLite snapshots. An additional file snapshot survived `rm --data` and blocked retirement until the owner separately archived the unmatched project.
* Stale system and user jobs with a login activation link blocked retirement. A foreign Caddy admin socket, replacement executable, wrong account, root, changed settings, mixed schema, hardlink, symlink and unsafe ownership were refused. Edits made before review also failed, including mixed Caddy servers, foreign device credentials, a mismatched session or manifest, an invalid expiry and a nonempty setup marker. Unrecognized files introduced before reset and during recovery remained intact.
* The two accounts had three registered checkouts. Previews left the destination untouched. Missing checkout identity, unsafe directory permissions, a held lock, linked or foreign files and a publication race blocked removal. The conflicting file survived.
* One account exited after each of six durable inventory changes and after syncing each of two anonymous notice files. The same account exited after each of 14 individually synced removals. Every stale approval failed. Each outstanding file matched its pre-reset fingerprint. A fresh inventory listed the exact remaining files. The second account remained unchanged until its separately approved one-shot reset. Both final removal lists were empty. The private notices remained. Source files, application databases, snapshots, private integration credentials and Caddy keys retained their original content and ownership.
* An occupied listener blocked installation. A clean two-account install issued a distinct CA. Fresh checkouts served private HTTPS on separate names, both old HTTPS ports refused connections and the independent Caddy service still answered on 127.0.0.2.
* Starting each original checkout returned `retained_data` before setup. The account's authenticated dashboard API showed the exact retained resources, rejected stale approval and reserved an empty directory only with approval of every match. A newly recorded external store then blocked startup on both accounts. Reviewing the updated list preserved the directory inode and contents. Each original setup count stayed at one, and the old databases and snapshots remained intact.

### Gate F browser decisions

Alice used Chromium 155.0.8059.84 and Bob used Brave with Chromium 156.0.8078.48. The [installed dashboard test](../tests/fixtures/hmr/check-retention-installed.mjs) gave each owner a separate checkout matching the retired project ID. Both browsers displayed the exact notice IDs, projects, source paths and data paths. The start confirmation stayed unavailable during review.

For both **Use empty data** and **Keep workspace data**, the test recorded another matching notice after the confirmation opened. Each stale submission returned HTTP 409, showed a visible warning about changed data and removed the confirmation button. The CLI also refused startup. After a new review, the first decision reserved an empty directory. Another notice then blocked setup again. The second decision preserved the directory inode and a file the owner had added. Setup ran exactly once, after the owner explicitly chose **Start environment**.

The extended `680f16f3` fixture passed 20 groups with the `317a3c30` core
archive. A real guest user manager started the released oneshot. The test
interrupted disablement and removal and checked that the owner could
resume. Both loaded HTTP and HTTPS relays stopped, their unit fragments
were removed and the new HTTPS socket activated the native edge.
The stale-job fixtures ran separately.

These were process interruptions in a RAM-backed guest. Power loss, a live administrator's service retirement, custom layouts, macOS, system trust changes, remote access and any actual deployment remain unverified here. The stale jobs were controlled fixtures removed individually by the test after checking their identity. Keep the cutover gate closed.
