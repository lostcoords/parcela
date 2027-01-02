# Embedded device enrollment and operator policy

This Linux candidate requires `native-tailnet`, which includes `native-headless`. The [live dashboard check](native-private-access.md#live-dashboard-result) covers enrollment and HTTPS. N9 and N12 still have open checks.

## Enroll once

Start with a working local installation. The operator runs the installed executable as root. A plan reads the local installation and the receipt without starting the SDK or consuming input.

```sh
/opt/parcela/bin/parcela install --plan --enroll-tailnet
```

Create a [one-off Tailscale auth key](https://tailscale.com/docs/features/access-control/auth-keys) for a persistent device. Restrict the tag and access policy to this installation. Parcela can check the token shape. The tailnet administrator controls whether the token is single-use. Keep the key out of command arguments, YAML, environment variables, shell history and logs.

Run the following command with a protected descriptor on stdin. An administrator's secret manager can supply a root-owned pipe. A root-owned, single-link file in private volatile storage also works. The descriptor must be a pipe or regular file with mode 0400 or 0600. Supply one ASCII key and an optional final LF. Terminal input is rejected.

```sh
/opt/parcela/bin/parcela install --enroll-tailnet
```

The installer checks the current executable, service accounts, policy and private state location. It serializes enrollment with other installation work. It saves a random `parcela-` name with 16 lowercase Base32 characters in the root-only installation journal before transmitting the key. A short-lived process runs as the dedicated edge UID without supplementary groups. It authenticates a private Unix socket from its root parent, receives the key through that socket and creates `/var/lib/parcela/edge/tsnet` with mode 0700. Only the edge identity opens that store. The helper uses a scrubbed environment and discards stdout and stderr. The key never enters the journal. Enrollment alone authorizes no app, browser, certificate or persistent network access.

**Check the identity independently.** Compare the returned node, tailnet, set of IP addresses and exact MagicDNS name with the admin console. Preserve the receipt's address order when copying it into the policy. DNS collisions can add a numeric suffix to the assigned hostname. Keep the generated name unchanged. Repeating the command after success prints the saved receipt without checking live status.

**Interrupted enrollment.** Run the same command again without a key. After the journal records an attempt, retries can only inspect the offline marker. A missing, corrupt or mismatched record blocks approval. Even a crash before key delivery can leave an attempt pending. Check the tailnet for a partially enrolled device and revoke unused credentials. Preserve the store and journal for investigation. This candidate has no automatic reset or second enrollment path.

## Grant access

Public issuance discloses full DNS names in [Certificate Transparency logs](https://tailscale.com/docs/how-to/set-up-https-certificates). A dashboard or Services policy requires `acknowledge_public_ct: true`. App-only operator domains can omit that field. The operator controls the certificate lifecycle for those domains.

Use a protected, root-owned policy outside the project. Replace every example identity with the independently verified receipt. The two logins below illustrate separate permissions. Alice may pair a dashboard on the device FQDN. Bob may request a share for an explicitly approved app. Each audience still requires its own admission checks.

```yaml
schema: 1
accounts:
  - login: alice
    headless: true
  - login: bob
tailnet:
  name: parcela-aaaaaaaaaaaaaaaa
  device:
    fqdn: parcela-aaaaaaaaaaaaaaaa-2.team.ts.net
    node: node1
    tailnet: tail1
    ips: [100.98.1.1, "fd7a:115c:a1e0::11"]
  names: services
  acknowledge_public_ct: true
  dashboard: [alice]
  apps: [bob]
  services:
    - owner: bob
      fqdn: app-bbbbbbbbbb.team.ts.net
      ips: [100.98.1.2]
      sole_host: node1
```

For the dashboard alone omit `apps` and `services`. A dashboard requires an enabled headless login. It uses the device hostname and needs no Service definition. For apps, use the opaque name assigned to the endpoint. Follow [Tailscale Service setup](https://tailscale.com/docs/features/tsnet/how-to/register-service) for private TCP 443. Verify the VIPs and that this exact tagged device is the only approved host. A local policy cannot prevent a tailnet administrator from adding a second host later. Omitted Service approvals grant no endpoint. Keep Services within one mutually trusted group.

For operator DNS, keep the verified name, identity and audience selections. Replace `names: services` and the entire `services` list with the following fields under `tailnet`.

```yaml
  names: domains
  zones:
    - owner: bob
      suffix: preview.example
      certificate: /var/lib/parcela/edge/certificates/preview.example/chain.pem
      key: /var/lib/parcela/edge/certificates/preview.example/key.pem
      aliases:
        storefront-abcdefghij: storefront
```

Provide one non-overlapping zone per app owner. Point its wildcard at the device's verified private addresses. Use separate registrable domains for unrelated trust groups. The edge only accepts the fixed paths shown for each suffix. Place single-link PEM files in private directories owned by the edge with protected ancestors. Both files must belong to the dedicated edge UID. Use 0600 or 0400 for the private key and 0644 or stricter for the chain. The edge checks the certificate, key, trust chain, validity and hostname scope before publication. Keep machine CA keys and unrelated administrator keys outside the edge's access.

Each app gets a [short name](native-ingress-urls.md#the-name-decision) by itself, and `parcela.<zone>` redirects to the owner's dashboard. The optional `aliases` map chooses another one, and can't use `parcela`. It uses labels within this zone. Copy the exact canonical label from the primary checkout's candidate URL and assign a free short label. In this example `https://storefront.preview.example` redirects to `https://storefront-abcdefghij.preview.example` while that endpoint is shared. DNS and the certificate must cover both names. The redirect preserves the path and query. Visitor approval happens at the canonical address. Stopping the run or ending the share withdraws both names. Other checkouts keep their own URLs.

```sh
/opt/parcela/bin/parcela install --plan --policy /etc/parcela/approved.yaml
/opt/parcela/bin/parcela install --policy /etc/parcela/approved.yaml
```

The Linux x86-64 `native-review` build accepts a separate
[read-only inbox](native-review-control.md#install-the-inbox-in-a-disposable-machine)
in domain mode. Supply the full `tailnet.review` selection alongside any
app or dashboard grants. Only the selected owner sees the link.

The installer resolves login names to enrollment IDs. A supplied `tailnet` object replaces the entire audience selection. Omitting it retains surviving grants, disabling headless removes that login's dashboard grant and disabling an account removes all its grants. A replacement enrollment starts without inherited permissions. Losing the final audience closes the transport.

The installer assigns a separate authorization UUID to each dashboard enrollment. It stays stable through an unchanged grant on the same installation and device, even if an unrelated quota or app permission changes. Removing a dashboard grant, turning off its headless login, replacing the account or withdrawing the entire tailnet ends that authorization. Granting access again creates a new UUID. The operator document accepts login names only.

On startup the edge compares its recorded grants before restoring any peer monitors. It suspends old approvals even when it missed the intermediate withdrawal or crashed during an update. Unchanged grants keep their approvals. Pair again after reauthorization. If the same account still has a suspended record, inspect it with `parcela ui --devices`, revoke the exact old peer using `parcela ui --revoke NODE`, then start `parcela ui --pair` in an interactive terminal. Revoke paired devices before replacing a login whenever possible. Disabling a login suspends the device reservation. Only explicit re-enrollment after retirement of the old account state releases the suspended binding. The edge keeps the old credential digest and requires a fresh browser pairing. Other accounts keep their approvals.

## Test approved accounts

Use a fresh private test installation. Follow the [owner and browser steps](native-private-access.md) to approve a control browser, share a single app and confirm cleanup. The account snapshot and dispatch registry of a prior private prototype are incompatible. Keep the release installation and its data separate.

## Withdraw and verify

Apply `schema: 1` with `tailnet: false` to withdraw persistent network authority. The device receipt and private state remain available for later explicit approval. Disabling access keeps the installation enrolled.

### Remove the installation

Stop all runs. As the administrator, review `parcela uninstall --plan` and compare the name, node, IPs and tailnet with the operator's record. The plan makes no network request. `parcela uninstall` stops the jobs, then contacts the tailnet to [sign out](https://pkg.go.dev/tailscale.com/client/local#Client.Logout) even if private access was disabled. The restricted helper opens only the pinned embedded store. It requests no HTTPS listener, Service, certificate or new enrollment. The administrator records `logged_out` before retiring the private tree. Separately review the device record, Service assignments, DNS and client trust.

Use the installed executable for removal. A different build must finish a verified upgrade first. The installer publishes a durable withdrawal marker before changing the private removal journal. The marker alone inhibits the device, including on a running edge. A helper that loses its installer is killed. While the helper still holds its lock another installer cannot take over.

If logout fails or its reply is lost, the machine keeps the receipt and state. A pending removal blocks new runs and the private listener, including after reboot. Retry `parcela uninstall`. For an incomplete enrollment, first attempt offline recovery with `install --enroll-tailnet` and no key.

If the pinned device cannot reconnect, independently remove it from the tailnet. Match the entire receipt, including any DNS collision suffix. For an interrupted enrollment check for every registration associated with that reserved name and revoke any unused key. Only when the operator has confirmed the device is gone, repeat the plan with `--confirm-removed-device NAME` using the exact generated `parcela-…` name. Applying that option records `operator_confirmed` without an SDK acknowledgement. Never substitute the machine's own Tailscale name or sign out the system daemon.

Only an enabled policy removes the edge unit's local IP restriction to permit DNS, control-plane, peer and relay connectivity. It keeps the edge unprivileged and leaves the signer restricted to Unix sockets. A transport policy change restarts the edge while PID 1 keeps the loopback sockets. The installer checks local readiness. Check private connectivity, browser admission and revocation separately.

## Evidence boundary

The focused tests use policy documents, in-memory installation transactions and a local Unix socket pair with synthetic data. They cover conflicting options, disabled features, bounded input, refusal of shared descriptors, redaction, lost replies, receipt pinning, account replacement, CT approval, Service VIPs, operator paths, systemd unit generation and maintenance scope. Disposable SQLite tests cover clean and interrupted opens after a missed withdrawal, a failed policy transaction, staged approvals and unaffected owners. They never call a live SDK. A [separate live check](native-private-access.md#live-dashboard-result) exercised registration, public certificate issuance, peer checks, revocation, reboot and sign-out. App sharing and certificate renewal still need live verification.
