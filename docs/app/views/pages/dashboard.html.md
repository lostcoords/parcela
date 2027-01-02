# Use the dashboard

Open an app, read its logs or restart one service while the rest of the project keeps running.

Run this command in a private terminal on the computer running the app.

```sh
parcela ui
```

Choose `l` if prompted. Open the one-use link on that computer. It signs you in as the account that requested it. Keep it private.

If you already paired this browser with a remote machine, open the address you bookmarked in the same browser profile.

A `.localhost` link only works on the server. To manage a project from a different computer, [use the private dashboard](#use-a-different-computer) if your administrator has enabled it.

## Reopen the local dashboard

Bookmark `https://parcela.localhost` if the [portless shortcut](/docs/installation#dashboard-shortcut) is enabled. With the default installation use `https://parcela.localhost:1443`. If your administrator chose another HTTPS port, use that port.

On a single-account installation, the shortcut takes you to your dashboard. With several accounts, enter the alias shown by `parcela doctor`. This browser remembers your choice. Append `/choose` to the shortcut to switch accounts.

The address changes to your account's own dashboard. The bookmark contains no sign-in credentials. If your session has expired or your user service is offline, run `parcela ui` again.

## Find your checkout

**Projects** shows each checkout as a plot of land with one building per service. Tall buildings are running, and dashed outlines are stopped. Each project has its own color. Click its icon to choose another. Anything that needs a decision is listed first, under **Needs attention**.

Choose a checkout to open its page.

- **Services** shows what is running, with its logs and a restart button. Each web service lists where you can open it: on the host, over Tailscale or on your LAN. Share it and approve visitors there.
- **Commands & data** shows what Start will run and where the data lives.
- **Details** has the IDs, ports and reserved names, and lets you remove the checkout.

**Start** and **Stop** control the whole checkout. Your browser's Back button returns to the list as you left it. To make room, click the Parcela logo. Only the icons stay until you click it again, and this browser remembers it.

**Services** lists one row per service across active runs. Filter by status or press `/` and enter a service name, process ID or port. Check the **Checkout** column, then choose the project name in that row to open the checkout.

For a web service, open the chevron in its row. You'll see the local URL, available sharing controls and any LAN or Tailscale address. A worker without an HTTP server has no URL.

To find a stopped checkout or an inactive address, search **Projects** by directory, hostname, workspace ID or run ID. Press `Esc` in the search box to clear the text.

**Ready** means the app checks passed and the local HTTP routes are live. If one server fails, another in the same checkout can still have a working link. Check the path before using **Stop**.

| You want to | Where to look |
| --- | --- |
| Open a local app | On the host, choose a linked port in **Services** to open the verified local HTTPS URL in a new tab. |
| Find a checkout you haven't registered | In the menu, choose **Add checkout**. Select a source in the same repository and choose **Browse checkouts**. |
| Match a run to your terminal | Open the checkout's **Details** tab for the workspace and run IDs. |
| Find the first failure | Under **Needs attention**, choose **Inspect**. Check **Logs** for that service. |
| Check an access request | In **Sharing**, compare the code with the person who asked to connect. |
| See what other devices can open | **Sharing** starts with a map of each network, what answers on it and the apps it opens. |
| Check the HTTPS port or CA fingerprint | In **Settings**, look under **This machine**. The fingerprint is in **Technical details**. |

## Add a checkout

For a new project, open its directory in your usual terminal on the host. Run `parcela init` and review `parcela.yaml`. Run `parcela up` so later starts can find the tools on your PATH. Refresh **Projects** and choose the project name.

To register a checkout without running its commands, use `parcela init --inputs`. You can find both commands under **Add checkout**.

For a project already in **Projects**, choose **New checkout** beside its other checkouts. Select the source folder and choose **New checkout** again. Check the source path, the commit and the folder Parcela will create. Your pending edits stay in the original folder. You can also [register a checkout that already exists](/docs/worktrees#find-a-sibling).

New checkouts stay stopped. Open **Start** to review the first run. If you use tools from your terminal, copy the start command for the new folder and run it on the host with those tools active. Each checkout has its own private inputs.

## Check what Start will run

Choose **Start** and check each command, its working directory and the hooks. You can read the same plan at any time under **Commands & data**. The commands run with your permissions and may change files or reach an external database.

The confirmation lists variable names. Only the owner supplies [private values](/docs/configuration#private-inputs). If you change the file while the confirmation is open, review the new plan before starting.

## Read service logs

Choose the terminal icon beside a service to open its latest logs. Colors distinguish common log levels and preserve supported terminal colors. The service picker also lists logs from hooks. Check for secrets before copying any output.

- **Older** and **Newer** page through the output Parcela still has for this run. A very long line can continue onto the next page.
- **Filter this page** searches the visible page, ignoring case and color codes.
- **Follow** checks for new output every two seconds while the tab is visible. Scroll up to pause. **Refresh logs** returns to the latest output.

Starting a new run clears the previous logs. Save any output you need before starting again.

## Restart one service

After fixing a problem, choose the circular arrows beside the service or **Restart** in **Logs** if the service supports it. Check the service and checkout before choosing **Restart service**. The run supervisor checks its dependencies again. Other services can continue running.

If you opened the review from **Logs**, choose **Back** or press `Esc` to return without restarting. Your filter and scroll position stay in place. **Follow** stays paused.

To apply edits to the manifest or private inputs, stop the run and review a new start. Repeating `parcela up` on a running checkout can return the saved plan.

## Share a service

A new app opens only on the host. To use it on your phone or show it to someone, open the running checkout and choose **Share on Tailscale** or **Share on LAN** beside the service. You'll see the networks your administrator enabled. Review the address, audience and duration. The link then appears in the same row. **Sharing** in the menu maps what each network can open. There you can also share every app when it starts. Once the tailnet address is published, use **Open shared app** for your own browser or give the address privately to a visitor. [Compare the code and approve the browser](/docs/sharing#approve-a-visitor) there. **End sharing** closes that address and leaves the app running on the host.

## Stop or retire

**Stop** ends the run and its shares. The checkout keeps its local addresses for next time.

On a stopped checkout, **Remove checkout** under **Details** opens a review. **Remove from Parcela** gives up its registration and addresses while keeping the folder. If you also want to delete the folder, [review the separate deletion step](/docs/worktrees#retire-a-checkout). A final teardown command needs its own approval and can delete data.

## Use a different computer

Keep using your bookmark in the paired browser profile. If you lose it, run `ssh HOST parcela ui` with the name you use for SSH. For a new profile or device, [pair it once over SSH](/docs/shared-machines#pair-a-browser-over-ssh).

Each installation gets a Tailscale device name starting with `parcela-` and a random ID. Your browser approval belongs to the exact dashboard address. A [custom domain for shared apps](/docs/sharing#share-on-a-tailnet) leaves the dashboard address unchanged.

Local addresses open only on the server, so you can copy them but not open them from here. On another computer, choose **Share to open here** on a checkout's card. Once the share is published, the card links to the app. Each app requires [separate access](/docs/sharing).

**Pull requests** appears only when the administrator has configured a read-only inbox. Open it and sign in with GitHub to see reviews.

The **Pull requests** page depends on a separate [review service](/docs/reviews). A listed PR has no running app until the review and launch requirements are met.
