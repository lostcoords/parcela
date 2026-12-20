# Use the dashboard

Run `parcela ui` on the computer running your app. For a local browser, choose `l` if prompted and open the one-use link on that computer. It signs you in as the account that requested it. Keep the link private.

A one-use `.localhost` link works only on the server. To sign in from your Mac, [use the private dashboard](#use-a-different-computer) if your administrator has enabled it.

## Find your checkout

In **Projects**, choose a name to see every checkout registered for that project. Each checkout lists its services. A web service shows its local URL and, if you shared it, its LAN or Tailscale address. A worker without an HTTP server has no URL.

Press `/` to search. Try a directory, service name or port. If you have a URL, paste the hostname to find the checkout that owns it. You can also search by workspace or run ID.

**Ready** means the app checks passed and the local HTTP routes are live. If one server fails, another in the same checkout can still have a working link. Check the path before using **Stop**.

| You want to | Where to look |
| --- | --- |
| Open a local app | On the host, choose **Open** or **Copy URL** beside the running service. |
| Find a checkout you haven't registered | Find a checkout in the same repository. Choose **Browse Git worktrees** or **Browse jj workspaces**. |
| Match a run to your terminal | Open **Technical details** for the workspace and run IDs. |
| Find the first failure | In **Issues**, open the affected checkout. Check **Logs** for that service. |
| Check an access request | In **Browser access**, compare the code with the person who asked to connect. |
| Check the HTTPS port or CA fingerprint | **Settings** shows machine policy and your account limits. |

## Add a checkout

For a new project, open its directory in your usual terminal on the host. Run `parcela init` and review `parcela.yaml`. Run `parcela up` so later starts can find the tools on your PATH. Refresh **Projects** and choose the project name.

To register a checkout without running its commands, use `parcela init --inputs`. **Add checkout** shows both options.

For a registered project, [browse a sibling or create a Git worktree](/docs/worktrees#find-a-sibling). A new registration is stopped. A private input file belongs to one checkout, so review its required variables before the first run.

## Check what Start will run

Choose **Start** to review the checkout. Read **Commands & data**. Check the working directory and the hooks that prepare data. A command can change files or reach an external database with your permissions.

The confirmation lists variable names. Only the owner supplies [private values](/docs/configuration#private-inputs). If you change the file while the confirmation is open, review the new plan before starting.

## Restart one service

Open the logs for the failed service. Fix the cause, then choose **Restart** next to that service when available. The run supervisor checks its dependencies again. Other services can continue running.

To apply edits to the manifest or private inputs, stop the run and review a new start. Repeating `parcela up` on a running checkout can return the saved plan.

## Stop or retire

**Stop** ends the run and its shares. You can reopen the same checkout later. **Retire checkout** gives up its registration and every reserved name. A final teardown command, if the project has one, needs its own approval and can delete data. [Review cleanup choices](/docs/worktrees#retire-a-checkout).

## Use a different computer

The [private dashboard pilot](/docs/shared-machines#pair-a-browser-over-ssh) uses the installation's embedded Tailscale device. Run `ssh -t HOST parcela ui --pair` with your server's SSH name. Open the address on your Mac. Compare the code before approving. Use the bookmark in the same browser profile on that Mac for later visits.

Each installation gets a Tailscale device name starting with `parcela-` and a random ID. Your browser approval belongs to the exact dashboard address. A [custom domain for shared apps](/docs/sharing#share-on-a-tailnet) leaves the dashboard address unchanged.

On your Mac, **Host only** marks a local URL that opens on the server. For a service shared over Tailscale, choose **Open shared app** under its project. Each app requires [separate access](/docs/sharing).

**Pull requests** appears only when the administrator has configured a read-only inbox. Open it and sign in with GitHub to see reviews.

The **Pull requests** page depends on a separate [review service](/docs/reviews). A listed PR has no running app until the review and launch requirements are met.
