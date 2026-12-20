# Troubleshooting

Check `parcela --version` before changing anything. These steps apply to the native build. If your CLI uses Caddy, see [the published CLI guide](/docs/released).

## Start with the affected checkout

```sh
parcela doctor
parcela status -v
parcela logs -n 40
```

Check the path and workspace ID first. For another directory use `-C PATH`. For a missing checkout use `-w ID`. If `doctor` reports a problem with the installation, fix that before editing the project.

## My terminal finds a different tool

Use `type -a parcela` to check for a stale shim or personal install. The managed Linux CLI normally resolves through `/usr/local/bin/parcela` to `/opt/parcela/bin/parcela`.

If the logs say a command is missing, open a terminal in the checkout. For Ruby, check which executable actually runs.

```sh
type -a ruby
ruby -rrbconfig -e 'puts RbConfig.ruby'
bundle check
```

Select the right version. Stop the existing run and use `parcela up` here to refresh the checkout's [tool directories](/docs/configuration#how-parcela-finds-tools). This also repairs a saved path after a move or runtime upgrade.

If a custom stop is waiting, restore its original tool directories and private inputs first. Retry `parcela -w ID down --if-run RUN` with the original IDs.

A private `PATH` overrides that list. If a shim needs your login settings, set a [private PATH](/docs/configuration#private-inputs) with the directory from the second command first. Bundler may also need a project-local dependency directory. A shell alias or exported password won't carry over.

## My account was just enrolled

Open a new login session and check `id -Gn` there. Long-running editors and terminal multiplexers can retain the groups they had when they started. Don't change ownership of a private account directory to make the error disappear.

Your user service can be idle before first use. If `parcela doctor` reports an incompatible version, ask the administrator to check the installed executable and running services.

## The browser warns about the certificate

Check the address and the CA fingerprint in `parcela doctor`. Compare it with an independent record from the administrator. If it differs, stop. A new installation can have a different CA on the same port.

When the fingerprints match, use [the certificate steps](/docs/getting-started#open-the-https-address). A browser can have a separate trust store. Keep certificate verification enabled.

## The site won't open

| What you see | What to check |
| --- | --- |
| Connection refused | Use the exact host and port from `parcela status`. Check the two listener results in `doctor`. |
| Name won't resolve | Check that the client resolves the full `.localhost` name on this machine. A phone or second computer needs a [shared address](/docs/sharing). |
| A stopped page or 503 | A stopped checkout can keep its URL. In **Projects**, press `/` and search for the hostname. Check the path and review the commands before you restart it. |
| A readiness timeout | Check the server binds `127.0.0.1:$PORT` and that its health path returns 2xx without signing in. |
| HTTP 403 | Check which component refused the request. The app may reject the hostname. A visitor may still need approval. |
| A page loads but hot updates fail | Check the WebSocket destination in the browser. Use the external HTTPS host and port for the browser connection. |

## A service stopped

Run `parcela logs SERVICE` with the name from `parcela status -v`. A web server that exits with code zero still leaves its address unavailable. Check `exit_issue` in JSON status. A worker meant to finish once can exit normally.

Fix the failed command or its dependencies, then choose **Restart** for that service in the local dashboard. A sibling can still be serving requests. To apply a different startup plan, stop the workspace and start it again.

## A stop didn't finish

If `release_pending` is true, check the current run ID. Choose **Finish stop** or use `parcela -w "$WORKSPACE" down --if-run "$RUN"`. A different run ID means the app has restarted. Recheck it before doing anything else.

If `cleanup_uncertain` appears, inspect the saved run and logs. Avoid deleting locks or killing a process by name. A new process may already be using that port.

## An old stop is still pending

After a reboot, the run supervisor may have no record of whether a service's external stop command finished. Inspect the resources named in the message. Verify cleanup independently before confirming.

Only when status recommends this exact action for the previous boot, use the command it prints with the recorded IDs.

```sh
parcela -w "$WORKSPACE" down --if-run "$RUN" --confirm-previous-stop
```

The command records your decision. It won't replay the uncertain service command. Parcela still checks the assigned Compose resources. A confirmation can't turn a failed teardown into a successful one.

## A checkout moved or has older data

Use [reconnect](/docs/worktrees#move-a-checkout) for the original directory. If you see `retained_data`, inspect the earlier paths, volumes and setup effects before approving a new start. An empty folder at a familiar path can be a different checkout.

If `retirement_pending` appears, review **Finish retirement** in the local dashboard. Verify the reserved names and any final hook result first.

## Sharing is unavailable

Check the installation's network options with `parcela doctor`. The base build runs local apps only. In **Issues**, check whether the name is still being verified or a previous grant is still closing. See [visitor approval and withdrawal](/docs/sharing#approve-a-visitor).

For a reproducible problem, [report the symptom](/contact) with private values removed.
