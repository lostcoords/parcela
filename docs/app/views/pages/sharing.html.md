# Share one service

Share an app with your own devices or with people you approve. Nothing becomes public on the internet, and a project file can't publish an app.

Private sharing is optional in the Linux pilot. Check `parcela doctor` for the networks your installation supports. The default build serves local apps only.

![An owner publishes a single service. The visitor requests access and the owner checks the code before a request reaches the app.](../diagrams/sharing.mmd)

## Check the app first

A development server can expose source code or let a visitor change data. Use disposable inputs and only approve people you trust with the app's normal actions.

In the [dashboard](/docs/dashboard), open **Projects** and select a checkout. Under **Services**, each web service lists the places it can be opened from. Choose **Share on Tailscale** or **Share on LAN**. The same row then shows the shared link, and visitor requests appear below it. Once a tailnet share is published, **Open shared app** opens it on your paired device.

From the terminal, run `parcela up` if needed. Use `parcela status` to find the service name. The examples use `web`. Run one sharing command for the network you intend to use.

## Share on the LAN

The administrator chooses a private interface and authorizes your login in a `native-lan` installation. The [LAN procedure](https://github.com/lostcoords/parcela/blob/main/specs/native-lan.md) covers the interface, mDNS and certificate checks.

```sh
parcela share lan web
```

Your visitor needs to trust the installation's local CA. Transfer the public certificate through a trusted channel and compare its fingerprint with `parcela doctor`. Never rely on a fingerprint displayed by the same untrusted page.

## Share on a tailnet

The `native-tailnet` build uses one embedded device for the installation. The administrator verifies the device and selects the naming policy. The private dashboard uses the device's own name. App addresses have two options.

| If the operator has | What the app needs |
| --- | --- |
| No custom domain | A Tailscale Service for the assigned name. Verify the virtual addresses, TCP 443 and the authorized host. Public certificate logs can reveal that name. |
| A private domain | An assigned account zone with private DNS and an operator-supplied certificate. The name must resolve to the approved device. |

Neither option changes Tailscale Serve on the host. Parcela doesn't use Funnel. If a required name or certificate is missing, the app stays local. Live private access still needs end-to-end verification.

```sh
parcela share tailnet web
```

If your account can share on Tailscale, each app is shared when it starts. Only your paired devices can open it until you approve someone. To share by hand instead, open **Sharing** in the dashboard and turn off **Share apps on Tailscale when they start**. If you end a share, it stays ended until the app starts again.

A private domain is the easier choice once you share more than a couple of apps. Each Tailscale Service needs its own approval from a tailnet administrator. With a domain, a new app needs none. It also gets a short address: `https://shop.your-domain` leads to the app's full one, and `https://parcela.your-domain` opens your dashboard from a paired device. If two checkouts would use the same short address, the older one keeps it.

Before sharing, run `parcela --json status` and check the service's `tailnet_candidate`. This is the address a share would use. Knowing it early lets your app prepare its allowed hosts and callback URLs. Changing the planned origin can require a reviewed restart. Parcela preserves the real request hostname.

## Open it on your own devices

A device you [paired with your dashboard](/docs/shared-machines#pair-a-browser-over-ssh) opens your apps on Tailscale right away, in any browser. If you revoke that device, its access to your apps ends too.

## Approve a visitor

1. Run `parcela --json status`. Wait for the grant in `shares` to report `published`. An address that's still being verified isn't ready to send.
2. Send that exact URL privately. The visitor opens it and chooses **Request access**.
3. In `parcela ui`, open **Sharing**. It lists every shared app. The same requests appear beside the service in its checkout. Check the workspace, service and requesting device. Compare the code with the visitor through a channel you already trust.
4. Approve the matching request. The visitor chooses **Open app** and signs in to the application if it asks.

On Tailscale the approval lasts until you revoke it, including after the app restarts. It belongs to that browser on that device, so copying the URL doesn't pass it on. On the LAN an approval ends with the share.

## Check the response

Find the browser under **Who can open it**. **Last app response** shows the latest status the app returned to that browser. A background request counts too. Ask the visitor to confirm the page they wanted actually opened.

A 403 before approval can come from Parcela. If **Last app response** shows 403 after approval, check the app's host rules and sign-in requirements.

## End access

- **Revoke access** disconnects one browser.
- **End sharing** withdraws one endpoint. In a terminal, use the [command for that grant](/docs/cli#share-and-unshare) from `parcela status -v`.
- `parcela unshare` withdraws every grant on this run and keeps the app running locally.
- `parcela down` ends the run.

Each endpoint has one external audience at a time. Withdraw its grant before switching networks. Repeating a share keeps its original deadline. If withdrawal is still pending, check **Needs attention** in **Projects** before trying to reuse the address.
