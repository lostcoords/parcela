# Worktrees and agents

Give each task its own checkout. A fix can stay open in one tab while you work on the next change in another. You can stop either run without stopping its sibling.

## Find a sibling

In a configured project, run these commands.

```sh
parcela init
parcela status --worktrees
```

The first command shows what the project would run. The second lists the checkouts Git or jj knows about and any matching registrations. It doesn't start your user service, register a directory or snapshot working changes.

In the [dashboard](/docs/dashboard), choose the project under **Projects**. If the checkout you want is missing, choose **Browse Git worktrees** or **Browse jj workspaces** on a checkout in the same repository.

You can register a checkout in a local or paired browser. Check the full path and revision before choosing **Register checkout**. Registration leaves the checkout stopped.

## Create a checkout

In your local or paired dashboard, open **Projects** and choose the project. Match the source folder, especially if several checkouts have the same name.

| Repository | What to choose | What Parcela creates |
| --- | --- | --- |
| Git | **New worktree** | A detached worktree at the commit you reviewed. Your original branch stays where it is. |
| jj | **New workspace** | A workspace based on the last recorded revision. Edits jj hasn't recorded stay in the source folder. |

Enter a name such as `signup`. Review the destination, project and revision before you confirm. That revision must include `parcela.yaml`. The new checkout stays stopped until you start it.

The dashboard runs jj with a temporary home and leaves your personal settings alone. If the repository still has `.jj/repo/config.toml` or `.jj/workspace-config.toml`, manage its workspaces from the terminal. Some versions of jj keep these files after copying the settings.

From a terminal, run the following command.

```sh
parcela create signup
```

The command prints the new directory. With jj, the terminal command uses the working copy and can record pending edits. Check your changes first. For a particular branch or revision, create the checkout with Git or jj and register it afterward.

Change to the new directory to review `parcela init`, set any [private inputs](/docs/configuration#private-inputs) and start the app with `parcela up`.

If registration fails after creation, inspect the new directory before trying again. Parcela leaves the checkout on disk.

## Names and isolation

![Two checkouts of the same project have independent workspace records, data paths and services.](../diagrams/ownership.mmd)

A new commit or branch name in the same directory keeps the registration. Two directories get separate workspace IDs even if they point at the same revision. When labels repeat, match the full path and workspace ID in `parcela status --worktrees -v`.

Each service runs with your operating system permissions. A trusted agent working as you can read files you can read. Give it a separate checkout to prevent conflicting edits. Use a [disposable VM](/docs/reviews) for untrusted changes.

## Set up a coding agent

For parallel coding agents, give each agent its own worktree and test data. If your tools already ran `git worktree add`, [find the sibling checkout](#find-a-sibling) before creating another.

Run `parcela init --prompt` for a starting point. Ask the agent to check how the project [separates its data](/docs/frameworks#separate-data) before the first start. Leave the original checkout and its private inputs alone.

For a handoff, record the host, the working directory and the workspace ID. Include the run ID if the next person might stop it. Share only the diagnostics they need. Keep dashboard links and private inputs out of the handoff.

### Install the skill for Claude Code

The [operating skill](/docs/operating-skill) covers both builds. With a native installation, review [the skill file](/assets/parcela-skill.txt) and save it as `.claude/skills/parcela/SKILL.md` in a trusted project.

Only the [published CLI](/docs/released) has `parcela --skill`. With that build, use the following block from the project root to install the bundled copy.

```sh
(
	set -eu
	skill_root=.claude
	skill_dir="$skill_root/skills/parcela"
	for skill_path in "$skill_root" "$skill_root/skills" "$skill_dir"; do
		if test -L "$skill_path"; then
			printf 'Refusing symlinked skill directory: %s\n' "$skill_path" >&2
			exit 1
		fi
	done
	mkdir -p "$skill_dir"
	stage=$(mktemp -d "$skill_dir/.install.XXXXXX")
	trap 'rm -f "$stage/SKILL.md"; rmdir "$stage"' EXIT
	parcela --skill > "$stage/SKILL.md"
	test -s "$stage/SKILL.md"
	ln "$stage/SKILL.md" "$skill_dir/"
)
```

The command refuses to replace an existing file. For a personal install, replace the `skill_root=.claude` line with `skill_root="$HOME/.claude"`. Compare the installed copy with the bundled one after an upgrade.

## Reproduce a test dataset

Declare the files and SQLite paths in [the data section](/docs/configuration#data). Stop the source workspace. In the local dashboard, open **Commands & data** and choose **Save snapshot**. Give the snapshot a unique name.

Register a second checkout of the same project. Before its first start, review its data policy and choose **Restore snapshot**. Pick a snapshot from the list or enter its exact name. Check the source checkout, workspace ID and destination before confirming. A restore needs fresh storage. External databases and Docker volumes stay outside the snapshot.

## Move a checkout

Stop the workspace first. After moving the original directory, reconnect it with its recorded ID.

```sh
parcela -w "$WORKSPACE" reconnect "$NEW_PATH"
```

Use the full workspace ID and the actual new path. Reconnection checks directory identity. A fresh clone at the same path needs its own registration. A verified move keeps the original names and data without starting a process.

## Retire a checkout

For a break, use `parcela down`. For permanent cleanup, open the stopped checkout and review **Reserved local URLs**. Include addresses from earlier runs.

If the project has a final hook, read it first. **Review teardown** shows the exact command and data paths. **Run teardown** can permanently change or delete data. Save anything you need before approving it. Once activated, this registration can't start another run, even if the hook fails.

For a stopped checkout, choose **Remove checkout**. Check the path, workspace ID and every address that will stop working.

- **Remove from Parcela** releases the registration and its names. It keeps the folder and your edits. Registering that folder again gives it new addresses.
- **Review folder deletion** checks a linked Git worktree or jj workspace. Check **Folder to delete** carefully. For a project inside a larger repository, the entire linked folder goes away. **Delete worktree and folder** confirms that choice.

Both choices skip teardown and keep Parcela's stored data and snapshots. A main checkout and a plain directory stay on disk.

To delete a linked folder, stop other programs writing to it first. Move or save any changes, including ignored files. Parcela checks the files against the recorded revision and refuses to remove a folder shared with another registration. Both deletion checks need Git to verify the stored files.

For jj, the folder must be a linked workspace with an empty working-copy commit and no `.git` entry of its own. If you’ve saved settings specifically for that workspace, choose **Remove from Parcela** to keep them. Repository settings can stay in place.

If a removal gets interrupted, check which files still exist. **Finish retirement** completes the registration change. It never retries folder deletion.

## Share with another device

A worktree address ending in `.localhost` is local to the browser's computer. Use [private sharing](/docs/sharing) to give another browser access to one running service.

## Reviewing an agent's pull request

For code you trust, open both local apps and compare them in separate tabs. Code from a pull request requires [the separate review workflow](/docs/reviews).

### List pull requests with a GitHub App

The published Linux CLI can read a private inbox. See [the published review tools](/docs/released#review-tools). The native inbox requires a separate operator setup.

### Capture an offline PR preview

The published build's offline capture displays images. The [native preview design](/docs/reviews#open-the-app) gives a disposable VM its own application origin. The pilot doesn't expose that launch option.
