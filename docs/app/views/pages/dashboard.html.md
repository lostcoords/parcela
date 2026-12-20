# Use the dashboard

Run `parcela ui` on the computer running your app. For a local browser, choose `l` if prompted and open the one-use link on that computer. It signs you in as the account that requested it. Keep the link private.

If you run `parcela ui` over SSH, the link still points to the server's loopback address. It can't sign you in from your Mac. [Use the private dashboard](#use-a-different-computer) if your administrator has enabled it.

## Find your checkout

Open **Environments**. Press `/` to search for a name, a directory or a workspace ID. If you have two copies of a project, check the path before using **Stop**.

Expand a row to see the services in that checkout. A green **Ready** state means the app checks passed and the local HTTP routes are live. When one server fails, a healthy sibling can still have a working link.

| You want to | Where to look |
| --- | --- |
| Find a sibling in the same repository | **Projects** lists the registered checkouts. Browse Git worktrees or jj workspaces from a local checkout. |
| Get a full address | In **Routes**, expand the published route. Choose **Open** or **Copy URL**. |
| Find the first failure | In **Issues**, open the affected checkout. Check **Logs** for that service. |
| Check an access request | In **Browser access**, compare the code with the person who asked to connect. |
| Check the HTTPS port or CA fingerprint | **Settings** shows machine policy and your account limits. |

## Add a checkout

Choose **Add checkout**. For a project that Parcela hasn't seen, open its directory in a terminal. Review `parcela init`, then use `parcela init --inputs` to register it without starting any commands. Refresh the dashboard.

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

The [private dashboard pilot](/docs/shared-machines#pair-a-browser-over-ssh) uses the installation's embedded Tailscale device. Run `parcela ui` over SSH and choose **Pair a device**. Open the device address on your Mac and compare the code before approving. Use your passkey for later visits. Live access from a Mac still needs verification.

App links marked **Host only** are local to the server. To open an app from your Mac, request [separate access](/docs/sharing).

The **Pull requests** page depends on a separate [review service](/docs/reviews). A listed PR has no running app until the review and launch requirements are met.
