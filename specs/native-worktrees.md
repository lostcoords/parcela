# Worktrees in the native candidate

Each checkout has its own workspace ID. Starting a sibling gives it its own service URLs and data directory. A branch rename, a new commit, or an edit in the existing checkout keeps that identity. Use the exact URL printed by `up`. Stopping leaves the reservation, data and source in place.

For several HTTP services, the one without a subdomain owns the main URL.
`up` and `status` list it first. Editing `parcela.yaml` does not change a
running workspace’s main URL. If that service goes down, the dashboard
still links to each sibling the edge confirms is published. A failed
service keeps the workspace unready for new sharing.

If an administrator changes the HTTPS port while the workspace is stopped,
`status` and **Projects** show the reserved hostname on the new port. Update
the bookmark before starting again. Port 443 has no explicit port suffix.

Registration and launch require a filesystem that reports directory creation times for the project and its VCS directories. Parcela checks the saved identities before claiming data, recovering a run, and releasing each command, including readiness probes and stop hooks. If the checkout moves or its repository changes while running, the agent withdraws its routes on the next check. Inspect and stop the run by ID.

Status keeps its suggested action tied to the selected workspace. For
example, from checkout A, `parcela -w B status` prints a command to stop
B using its full workspace and run IDs. After B restarts, the previous
command returns `run_changed` and leaves the new run alone. Use the UUID
from `parcela status --worktrees` in place of B.

The [account storage choice](native-installation.md#set-personal-limits-and-storage) applies at registration. Check **Data location** before preparing a sibling. A move keeps the original directory and any completed setup. To share one database server, give each workspace a separate database and role.

## Find and create checkouts

Run `parcela init` in a configured checkout to inspect the declared commands and data policy offline. To register the checkout without starting anything, use `parcela init --inputs`. The printed path is for the owner's optional private settings. Registration has no effect on files in the checkout.

From a trusted project, list the checkouts known to Git or jj and their Parcela registrations.

```sh
parcela status --worktrees
parcela --json status --worktrees
parcela create signup
```

The list shows physical project paths, Git branch and commit or jj workspace name, registration IDs, active leases and a next action. In a monorepo, run it from the subproject containing `parcela.yaml`. Parcela checks that relative path in each sibling. Project lookup stops at the checkout root. A missing manifest there cannot select an enclosing project, and a linked or dangling manifest is rejected. A missing or replaced registration stays visible. Use `parcela -w ID status --worktrees` to inspect a registration from outside the checkout.

Discovery opens the account index read-only and never starts the agent. It reads Git's worktree list or jj's workspace list without snapshotting the working copy. No status filters, hooks or project commands run. It makes no claim about uncommitted changes. If the optional VCS tool is unavailable, a warning explains the limited inventory. A plain directory works without either tool.

A path in the VCS list can outlive the checkout. Parcela checks the physical root, shared repository and nested project path before showing a branch, commit or workspace name. If a different repository now occupies that path, the list reports `unverified` or `conflict` and omits launch instructions. Inspect and repair stale entries with your VCS.

`create signup` prints the path of a stopped sibling and returns its workspace ID in JSON. Git checks the committed `parcela.yaml` at local HEAD before creating a detached worktree. It must be a regular file of at most 1 MiB, parse successfully and name the same project. Fix the commit and retry with the same name if this check fails. The CLI checks the file again after checkout, allowing line ending conversion. The CLI and dashboard register only the exact file they inspected. If a Git filter changed its contents, a concurrent edit arrived or another operation registered the checkout, inspect the retained worktree with `parcela status --worktrees`.

jj uses the current working copy. A registered path stays reserved even when missing on disk. An existing directory or symlink also blocks creation. If a later step fails, inspect the retained checkout. Parcela never rolls back by deleting source.

Use your VCS for other branch or revision choices. Review branch code, commands and data bindings before running `parcela up` there. Trusted worktrees run with your OS account's authority.

## Browse siblings in the dashboard

In **Projects**, select a project and find a verified checkout. Choose **Browse Git worktrees** or **Browse jj workspaces**. The selected path appears first. Search by branch, workspace name, commit, path or ID. **View environment** opens a verified sibling in the same list. Opening the dialog, searching and following that link never register a checkout or start a run.

**Active** means a run holds the registration, including during startup and shutdown. **Stopped** means the registration has no active run. Compare the full path and workspace ID when names repeat. Unregistered checkouts have no Parcela ID. A missing, replaced or conflicting checkout needs inspection on the host before it can be used.

On the local or paired dashboard, choose **Register checkout** for an existing unregistered sibling. Review the physical folder, project path, revision and data location. A fresh one-use confirmation selects that exact checkout. If the repository, checkout or manifest changes, refresh the list and review it again. The dashboard never accepts a destination path from a browser.

Use **New worktree** on the expanded source checkout in **Projects** or in the Git list to create a detached sibling. Choose a short name and check the proposed destination and local HEAD commit. Parcela checks the committed `parcela.yaml` for the same project before asking for confirmation. Commit the file first. Commands and uncommitted edits from the source stay there. Both actions leave a stopped registration. Review **Commands & data** before starting. If materialization fails, inspect the retained directory before choosing another name.

Choose **New workspace** for jj. The dashboard pins the recorded source revision and checks the committed project file. It pins the current operation ID, then runs `workspace add` at that exact operation. Only the newly reserved sibling receives files. A symbolic head can snapshot the source. jj 0.47 rejects `--ignore-working-copy` on `workspace add` because it must write the new workspace. The source workspace keeps its unrecorded edits. The CLI still uses the current working copy and can record edits. Both dashboards recheck the owner and any paired peer before approving a change.

The user service gives jj a private temporary home for each operation. Repository and workspace IDs work without reading your personal settings. Parcela discards the temporary metadata when the operation finishes. If the checkout still has a legacy `.jj/repo/config.toml` or `.jj/workspace-config.toml`, use jj in a terminal. Versions 0.46.0 and 0.47.1 kept both legacy files in the test fixture after copying their settings.

Opening the list or choosing **Refresh list** asks the user service to read the repository. Git reports the branch and commit, including detached checkouts. jj reports each workspace's last recorded commit without snapshotting edits. Neither listing checks for local changes. Use **Check Git status** on a single environment for change counts.

The user service ignores your interactive shell path and global Git configuration. On Linux it searches `/usr/local/bin`, `/usr/bin` and `/bin`. On macOS it uses system Git and checks the ownership and permissions of jj installed by an administrator at `/usr/local/bin/jj` or through Homebrew under `/opt/homebrew` or `/usr/local`. A Homebrew installation owned by a different login is unavailable.

If Git or jj is unavailable, the list shows registered paths only. A warning identifies an incomplete inventory, including old jj records without a root. The dashboard shows up to 128 paths within a 240 KiB row budget. Use the displayed `parcela -w ID status --worktrees` command in a terminal on the host for the CLI inventory.

## Keep a bookmark after moving a checkout

1. Save the workspace and run IDs from `parcela --json status`. Stop the observed run with `parcela -w ID down --if-run RUN`. If the directory has already moved, use the ID from a listing. A pending release still holds the lease.
2. Move the checkout with your VCS. For a linked Git worktree, use `git worktree move`. Check the links from both sides after moving a repository. Repair broken VCS links with the VCS itself. Leave dirty files in place.
3. Run `parcela -w ID reconnect PATH` with the physical path to the directory containing the moved `parcela.yaml`. From inside that directory, `reconnect .` works. Inspect `parcela -w ID status` and review the current manifest before starting again.

A successful reconnect keeps the original workspace and service reservations, logs, data, snapshots and setup history. It invalidates old dashboard confirmations. It starts no processes, changes no branch and copies no files. Reopening a bookmark alone never launches code.

Parcela checks the original directory inode and creation time, project ID, VCS kind, checkout root, VCS control directory and shared repository directory. The workspace must be stopped and the new path free. A redirected path, copy, different repository, cross-filesystem copy or missing creation time cannot prove continuity. A native VCS registration made before repository identities were recorded also lacks this proof. Never reassign its data or browser identity to a replacement directory.

A fresh registration checks [retained storage](native-installation.md#inspect-retained-storage-before-setup) before setup, including owner-recorded storage outside the installation.

The catalog reserves the destination while the data inventory verifies the same account, workspace, project, source identity, runtime and data directories. Only its recorded source path can change. A missing inventory record with existing data blocks the operation. After interruption, check status by ID. If it still shows the previous path, repeat the same reconnect with the same destination. A retry recognizes an inventory write that finished before the catalog committed. Retain the original files throughout recovery.

## Run an optional final hook

Most checkouts need only `down`. If the project declares `hooks.teardown`, **Commands & data** shows its command separately from the startup hooks. Both stopping an application and retiring its registration skip this hook.

A teardown command runs with the owner's authority. It can permanently delete local or external data. Back up anything you need first. If you want to transfer a snapshot, save it before teardown and restore it to a fresh sibling of the same project under this enrollment, before that sibling's first start. A directory reserved as empty already has a data record and cannot receive a restore.

1. Stop the observed run. In the local dashboard, expand the verified checkout under **Projects** and choose **Commands & data**.
2. Choose **Review teardown**. Check the command, checkout, resource ID, data path and private input names. This action needs a matching existing data record. A pending setup, an unreviewed storage decision or a current or recorded Compose binding blocks it. A paired browser cannot approve it.
3. Choose **Run teardown** only if you intend to end this registration. The supervisor uses one run slot. It allocates no service URLs or ports. Only the final command runs, with the current workspace variables and private inputs. Project variables requiring a service URL or an allocated port cannot resolve here.
4. Check `parcela -w ID status` and `parcela -w ID logs hooks_teardown`. The agent keeps earlier application logs. If the command fails, is stopped or loses its supervisor, check external data and finish any necessary work manually. A zero exit alone cannot prove that an interrupted command completed.
5. After activation this registration cannot start again. **Finish retirement** is a separate confirmation. The hook never replays during recovery, stop, retirement or uninstall.

The JSON fields `teardown` and `teardown_error` distinguish the result from `retirement_pending`. An unconfirmed result means Parcela cannot establish completion. Some effects may already have happened.

## Retire a registration

Stop the workspace, expand it under **Projects** and choose **Remove checkout**. Review the path and registration ID, especially when two worktrees have the same label. If you moved the checkout and want to keep its URLs, cancel and reconnect the original directory.

The review checks the directory identity and shows the repository check from the last status report. Opening the review alone reads no files inside the checkout and runs no Git, jj or Docker commands. It works even if the path is missing, redirected or replaced, or the manifest no longer parses.

For a verified checkout, choose **Check Git status** in the expanded
environment or the retirement review. The agent reads that worktree's
branch and commit and counts tracked and untracked paths. Counts exclude
ignored files and submodules. Local ignore rules apply. Your global ignore file can make terminal counts differ. Repository clean filters or a failed Git check can
leave the counts unknown. For jj, choose **Read jj revision** to see the
workspace name and last recorded commit. Parcela leaves unrecorded edits
alone. These are point-in-time observations. Refresh after making changes.

Check **Reserved local URLs** for every address the edge holds for this registration, including services from earlier runs. The review shows when no URLs were reserved or the edge already retired them. If the list is unavailable or changes, use **Refresh review** before confirming. Also check the last recorded teardown declaration, saved data paths, snapshot names and Compose inventory. A missing or unverifiable record cannot establish what remains on disk or on a Docker engine.

**Remove from Parcela** permanently retires the registration and **all** its reserved local URLs, including names absent from the last run. It runs no hooks and leaves source, data, snapshots, containers, networks and volumes untouched. A new registration gets new IDs and origins. The inventory at `~/.local/share/parcela/resources/<workspace-id>.json` identifies retained data. Treat private inputs and logs in the retained runtime as sensitive. A fresh registration requires a separate decision before setup.

If the reply is interrupted, check which files remain. While retirement is pending you cannot start, reconnect or change the registered data. **Finish retirement** confirms only the remaining registration and URL changes. It cannot authorize a hook or delete a folder.

### Delete a linked folder

**Review folder deletion** is a new request with its own approval. Check the entire path under **Folder to delete**, especially for a nested project. **Delete worktree and folder** also retires the registration and all its names. It leaves the main checkout, Git branches, Parcela data, snapshots and dependency resources in place.

- Stop processes that can write to the folder. The user service excludes competing Parcela starts, registrations and moves while deleting. Another program under the same login can still write during the last VCS command.
- A main checkout, plain directory, missing folder or overlapping registration cannot be deleted this way. Move aside changes, untracked or ignored files and empty directories. Save any commits still reachable only through this worktree. A Git branch or tag can keep a detached commit reachable.
- For jj, select a non-colocated linked workspace backed by Git. Keep the folder if the workspace has its own configuration ID. A repository configuration ID is fine. Leave a clean, empty working-copy commit with one parent. Every working-copy file, symlink and executable bit must agree with the recorded tree. Both paths need Git to verify that the object store can return the recorded bytes. A file over 64 MiB or a checkout over 256 MiB needs manual inspection.
- The browser sends a one-use approval bound to the checkout, revision and name reservation review. The user service checks the physical folder and files again, commits retirement intent and uses the VCS without force. If any check fails or the VCS cannot confirm removal, inspect the folder before continuing. There is no recursive filesystem fallback.

To distinguish similar checkout labels, paste a workspace or run ID in
**Projects**. Expand the checkout to see its source type. Open **Technical details**
for its full path and both IDs.

## Verification

Use the [offline Linux installation fixture](native-installation.md#reproduce-the-linux-check). Include signed Git, jj and runtime dependency packages to exercise both VCS paths in the guest. The fixture prints exactly which kinds of checkout it tested. The PostgreSQL check uses its own private network, PID and mount namespaces and an explicit local socket.

```sh
PARCELA_NO_TRUST=1 cargo test --locked --features native --lib -- machine::checkout project::discovery machine::account::catalog machine::account::dashboard::worktree machine::data::tests
PARCELA_CHROMIUM_EXECUTABLE=/usr/bin/chromium node tests/fixtures/hmr/check-dashboard.mjs
PARCELA_CHROMIUM_EXECUTABLE=/opt/brave-bin/brave node tests/fixtures/hmr/check-dashboard.mjs
scripts/check-install-vm "$BOOTSTRAP" "$PYTHON" "$SUDO" "$OPENSSL" "$GIT_PACKAGE" "$JJ_PACKAGE" "$ZLIB_NG"
scripts/check-native-data "$POSTGRESQL"
```

### Linux evidence

The Linux checkout tests exercised the dashboard inventory with disposable Git and jj repositories. They covered unchanged jj operations after unrecorded edits, a configured Git filter, stale registration revisions, a replaced sibling, a failed VCS listing and the display limit. The Chromium and Brave tests exercised the packaged client against a scripted account API. These browser checks use no installed agent or network listener.

On 2026-12-19, the offline Arch guest passed 30 installation checks including the worktree fixture with Git 2.56.0 and jj 0.46.0. As the enrolled, unprivileged user, the fixture moved a plain checkout, a linked Git worktree and a jj workspace while each had a live app. Reconnect refused the active lease. An ID-bound stop worked with no tools on PATH. Neither a new directory at the old path nor a symlink to the new path could take the registration. Reconnecting the physical directory kept the workspace ID, dirty file and setup count. A TLS-verified GET on the original service URL at port 32443 reached the successor run. The previous run ID could no longer stop it.

A separate fresh Linux guest listed an unconfigured directory with no tools on PATH. The catalog remained absent and the next doctor check reported that the account agent was stopped. An unconfigured nested Git checkout and a dangling manifest both blocked launch of an enclosing project. All three move cases passed again in that guest.

The isolated PostgreSQL 18.6 check under B8 verified two role-owned databases, a moved source, an unchanged setup decision and access to each original row after a new enrollment was denied the retained data. The native library tests covered Git branch rename, broken and repaired worktree links, a switched jj repository, a path collision, stale revisions, interrupted inventory publication and an unchanged SQLite resource and snapshot record.

These checks cover local continuity under B3 and B8. They do not establish browser-storage retirement, a live Compose transfer, network sharing or macOS support. Copy-based moves, workspace adoption across enrollments and automated VCS repair are unsupported.
