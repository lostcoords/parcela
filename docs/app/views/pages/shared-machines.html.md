# Shared machines

Two people can run a project named `shop` on the same computer. Both use port 1443. Each signs in to a separate dashboard and gets different app addresses.

![One installation handles HTTPS. Each developer's agent starts only that developer's projects.](../diagrams/native-ownership.mmd)

## Set up each login

An administrator [installs the native build](/docs/installation) and enrolls the developers who need it. Each developer signs in again and checks `parcela doctor`. Use a separate OS account for each person.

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

## Start an account agent at boot

This option requires the Linux `native-headless` build or the `native-tailnet` build that includes it. The administrator sets `headless: true` on the selected account in the installation policy.

After a reboot, the account agent can answer requests without a desktop login. Apps stay stopped. Check `headless` and `agent_connected` in `parcela --json doctor`. See the [boot procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-headless-boot.md) for service ownership and recovery.

## Pair a browser over SSH

This is the **optional private dashboard pilot**. It requires a working embedded Tailscale device, an approved account and a valid certificate. Live access from a Mac still needs verification. A standard loopback install has no pairing command.

![The owner compares a code over SSH. Later dashboard sessions use the approved browser and its passkey.](../diagrams/native-private.mmd)

1. Sign in over SSH as the enrolled developer. Run `parcela doctor` and check the private dashboard address and certificate.
2. Run `parcela ui --pair` in the interactive SSH terminal. Keep the terminal open.
3. On the Mac, open that exact device address in Brave. Choose **Pair this device** and create a passkey.
4. Compare the computer, account and network identity on both screens. If they match, type the displayed code in the SSH terminal. Press Enter without a code to cancel. The invitation lasts five minutes.
5. Sign in at the device address. Bookmark the address. You can close the SSH connection after pairing.

Future dashboard sessions require the passkey. The private URL contains no sign-in token. A paired browser still needs approval to open a shared app. Local app URLs say **Host only** because `.localhost` on the Mac points to the Mac.

## Remove a device

Use **Browser access** or list the account's paired devices with `parcela ui --devices`. On the server, use `parcela ui --revoke NODE` with the exact node ID. If revocation is pending while offline, repeat the command when the private channel reconnects.

For the device administrator, the [enrollment procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-tailnet-enrollment.md) covers one-time keys and removal of the installation device.
