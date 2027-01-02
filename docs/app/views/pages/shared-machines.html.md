# Shared machines

Two people can run a project named `shop` on the same computer. Both use port 1443. Each signs in to a separate dashboard and gets different app addresses.

![One installation handles HTTPS. Each user service starts projects under its own OS account.](../diagrams/native-ownership.mmd)

## Set up each login

An administrator [installs the native build](/docs/installation) and enrolls the developers who need it. Each developer signs in again and checks `parcela doctor`. Use a separate OS account for each person.

The HTTPS edge routes requests by name, so everyone can share port 1443. A single launcher for all projects would need permission to act as every developer.

Your user service runs as you. It reads your private settings and starts a run supervisor for each active checkout. The supervisor runs the project commands and keeps their logs under your account.

The edge accepts traffic on the two loopback addresses. Other local logins can connect to a local app or its backend port. Protect sensitive actions in the application itself. A development server that trusts everyone on localhost can expose other people's data on a shared machine.

## Choose a language runtime

On a laptop, activate the Ruby version you use for the project and run `parcela up` there. Parcela saves this checkout's [tool directories](/docs/configuration#how-parcela-finds-tools) for the next dashboard start. You can use a Ruby installed under your own login.

On a shared computer, an administrator can install one Ruby for several accounts. Each developer still chooses the version in their terminal. Keep project dependencies and credentials separate.

Some version managers put a small launcher called a shim on `PATH`. If it looks in your login's home for settings, it can fail under the app's private `HOME`. See [how to check which Ruby runs](/docs/troubleshooting#my-terminal-finds-a-different-tool).

## Choose who can open the app

| Goal | Required access |
| --- | --- |
| Work on this machine | An enrolled login and a local browser. |
| Open one app on a phone | A [private LAN grant](/docs/sharing#share-on-the-lan) and approval for that browser. |
| Manage a headless host | A private device, account permission and a browser paired with that account. |
| Open your app from your own laptop | A browser paired with your account. The app must be [shared on the tailnet](/docs/sharing#share-on-a-tailnet). |
| Let someone else open it | The same share and your approval for their browser. |

The CLI selects checkouts on the computer where you run it. Installing Parcela on a laptop doesn't register a second machine or give the laptop control over it.

## Start a user service at boot

This option requires the Linux `native-headless` build or the `native-tailnet` build that includes it. The administrator sets `headless: true` on the selected account in the installation policy.

After a reboot, the user service can answer requests without a desktop login. Apps stay stopped. Check `headless` and `agent_connected` in `parcela --json doctor`. See the [boot procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-headless-boot.md) for service ownership and recovery.

## Pair a browser over SSH

Use your usual Brave window on your Mac. Pair it once, then open the bookmark in that same profile. You can close SSH, quit Brave or restart the server without pairing again.

The administrator [enrolls the Linux server](https://github.com/lostcoords/parcela/blob/main/specs/native-tailnet-enrollment.md) and enables the private dashboard and startup at boot for your login. The Mac needs Tailscale and permission to reach the server's Parcela device over HTTPS. You don't need to install Parcela on the Mac.

**Use a profile you control.** Anyone who can use that unlocked profile can manage your projects. A different browser, profile or private window on the same Mac won't inherit your approval.

1. Run `ssh -t tower parcela ui --pair` in your owner terminal, using the SSH destination for your server.
2. Keep the terminal open and open its one-use link in the browser you want to pair. On another device, you can open the dashboard address and enter the terminal's eight-letter code. The dash is optional. Keep the link and code private. The invitation expires after five minutes. If the short code stops accepting retries, use the one-use link or start a fresh invitation.
3. With the link, select **Approve this browser** in the browser. With the short code, check the account, device and network identity in the terminal and type the comparison code shown in the browser. Press Enter without a code to cancel the comparison.
4. The dashboard opens automatically. Bookmark that address and close SSH. To find the address again, run `ssh HOST parcela ui`.

![Approve a browser over SSH once. Only that browser profile on the same device can reopen the dashboard. Other people need your approval to open an app.](../diagrams/native-private.mmd)

The dashboard checks the browser and device again when a session expires. **Sign out** stops automatic sign-in. Choose **Open dashboard** to return. To end permission permanently, revoke the approval below.

A pairing link opens the dashboard if the profile can still prove its approval. If site data was cleared or you want to use a fresh profile on the same device, pair there and review the replacement in SSH. Confirming signs the old profile out. A second device can be paired independently. To open an app on the Mac, request [separate access](/docs/sharing). Local addresses open only on the server, so the dashboard offers **Share to open here** instead.

## Remove a device

Open **Settings** and find the device under **Browsers**, or list the account's paired devices with `parcela ui --devices`. On the server, use `parcela ui --revoke NODE` with the exact node ID. If revocation is pending while offline, repeat the command when the private channel reconnects.

For the device administrator, the [enrollment procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-tailnet-enrollment.md) covers one-time keys and removal of the installation device.
