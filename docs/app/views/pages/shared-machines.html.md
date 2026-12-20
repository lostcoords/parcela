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
| Open the managed app from another laptop | A separate [tailnet grant](/docs/sharing#share-on-a-tailnet) and visitor approval. |

The CLI selects checkouts on the computer where you run it. Installing Parcela on a laptop doesn't register a second machine or give the laptop control over it.

## Start a user service at boot

This option requires the Linux `native-headless` build or the `native-tailnet` build that includes it. The administrator sets `headless: true` on the selected account in the installation policy.

After a reboot, the user service can answer requests without a desktop login. Apps stay stopped. Check `headless` and `agent_connected` in `parcela --json doctor`. See the [boot procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-headless-boot.md) for service ownership and recovery.

## Pair a browser over SSH

Open the server's dashboard directly in Brave on your Mac. You need SSH for the first approval. After that, use your bookmark and passkey. A `.localhost` link opens on the Mac itself.

The administrator installs the Linux `native-tailnet` build, [enrolls the server's own device](https://github.com/lostcoords/parcela/blob/main/specs/native-tailnet-enrollment.md) and enables dashboard access and startup at boot for your login. The Mac needs Tailscale and permission to reach that device over HTTPS. You don't need a custom domain, a shared app or a copy of Parcela on the Mac.

Tailscale identifies your Mac. The passkey confirms who can use the dashboard from that Mac. A session lasts up to eight hours and ends if the user service restarts. The [Mac browser check](https://github.com/lostcoords/parcela/blob/main/specs/native-private-access.md#live-dashboard-result) used a virtual authenticator. Hardware passkeys still need verification.

![Compare the code in the SSH terminal with Brave. Later dashboard sessions use a passkey. App visitors request access separately.](../diagrams/native-private.mmd)

1. Connect to the server over SSH as your enrolled user and run `parcela ui`. To run it directly from the Mac, use `ssh -t HOST parcela ui` with your server's SSH name. Check the account and the Tailscale address. If private access is unavailable, run `parcela doctor` and check **Private access** and **Private TLS**.
2. Choose **Pair a device** by typing `p` and pressing Enter. Keep the SSH terminal open. The invitation lasts five minutes.
3. On the Mac, open the exact HTTPS address in Brave. Check the hostname and certificate. Expand **First visit on this device?**, select **Pair this device** and create a passkey.
4. In SSH, check the server account and tailnet. Verify the Mac's Tailscale node and user ID. Compare the hostname and code in Brave with the ones in the terminal. Type the matching code in the terminal to approve. Press Enter without a code to cancel.
5. Sign in with your passkey. Bookmark the address and close SSH.

The bookmark has no sign-in token. Each new session needs your passkey. To open an app from the Mac, request [separate access](/docs/sharing). App links marked **Host only** belong to the server.

## Remove a device

Use **Browser access** or list the account's paired devices with `parcela ui --devices`. On the server, use `parcela ui --revoke NODE` with the exact node ID. If revocation is pending while offline, repeat the command when the private channel reconnects.

For the device administrator, the [enrollment procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-tailnet-enrollment.md) covers one-time keys and removal of the installation device.
