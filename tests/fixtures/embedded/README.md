# Embedded SDK fixture for the installed Linux VM

Use this archive only in the disposable `parcelavm` image. It implements the
single `ParcelaTsnetRequest` entry point expected by the Rust device crate.
It supplies synthetic device evidence and passes TLS bytes through a Unix
socket pair. The installer, edge, TLS, browser and agent remain
responsible for their own checks. Every guest process can choose a simulated
peer by port. This fixture provides no live tailnet evidence. The separate
`transport/tsnet/check --edge` suite exercises the real SDK.

## Stage a dedicated build

In an expendable **copy** of the source tree, with a dedicated Cargo target
directory that will never be used for distribution, run the following.

```sh
cp tests/fixtures/embedded/build.rs transport/tsnet/build.rs
CARGO_TARGET_DIR="$PWD/target/parcelavm" cargo build --offline --features native-tailnet
```

Use the staged executable only in the VM. The replacement build script
compiles this directory as a Go C archive using the standard library.
No production build script, CLI flag or environment switch selects it.
Discard both the staging tree and build outputs after the run.

The standalone checks need no guest, network access or credentials.

```sh
cd tests/fixtures/embedded
GOWORK=off GOPROXY=off go vet ./...
GOWORK=off GOPROXY=off go test -race ./...
```

## Guest contract

Boot with `-nic none`, the kernel argument `parcelavm` and ordinary IPv6
loopback procfs entries. The adapter requires the real and effective UID of
the nonroot `parcela-edge` account and rejects other interfaces and routes.
Only literal IPv4 loopback is used. No listener runs during enrollment.

1. Prepare `/run/parcela-vm-embedded` as `root:parcela-edge`, mode 0750.
   Use root-owned regular files of mode 0640 in that directory. Restore this
   volatile directory before edge startup on reboot.
2. Inside the guest, generate `tskey-auth-VMONLY` followed by 32 random
   lowercase hexadecimal digits. Put its lowercase SHA-256 hex digest
   (excluding the optional LF on stdin) in `auth.sha256`. Use the installer’s
   protected root-only stdin protocol. Never log the token. Leave
   `/var/lib/parcela/edge/tsnet` absent before fresh enrollment. The helper
   creates it as the edge UID with 0700 permissions. The adapter persists
   `parcela-device.json` there and checks that record on reopen. After
   logout the fixture retains this receipt and a `signed-out` marker.
3. The receipt has tailnet `vm-tailnet`, node `vm-device`, address
   `100.64.77.1` and name `<generated-name>.tail-test.ts.net`. Provide
   `device.crt` and `device.key` as PEM with the exact FQDN as the only DNS
   SAN. Provision the test issuer in the staged Rust verifier and disposable
   browser profile separately.
4. Forward the browser’s TCP connection without terminating TLS. Preserve
   the HTTPS origin on port 443. Peer `i` from 1 through 3 has node
   `vm-peer-i`, numeric node ID `100+i`, user `200+i` and address
   `100.64.77.(10+i)`. Device ports are `127.0.0.1:36441` through `36443`,
   in order. Operator domains use the same ports and their own edge PEMs.
5. Service slot `s` from 1 through 4 takes one VIP `100.64.78.s`, sole host
   `vm-device` and an opaque `app-<10 lowercase Base32 chars>.tail-test.ts.net`
   name. Use `service-s.crt` and `service-s.key`. For peer `i`, connect to
   loopback port `36500 + 10*s + i`. For instance, peer 2 on slot 1 uses
   `36512`. Each activation gets a new publication ID.

Use root-owned marker files in the volatile directory. Keep markers present
until the edge has observed the effect. The idle monitor checks every 100 ms.
Remove a marker before triggering the same event again.

| Marker | Effect |
| --- | --- |
| `offline-1` | Lose peer 1 transport and refuse connections until removed. |
| `rekey-1` | Rotate peer 1's key once and signal transport loss. |
| `identity-1` | Signal identity loss for peer 1 and refuse connections until removed. |
| `offline-device` | Close all sockets, including the dashboard. Refuse to open the embedded device until removed. |
| `pause-enroll`, `pause-logout` | Stop the restricted helper during the corresponding operation to exercise installer death. |
| `fail-logout` | Close the helper without signing out. Leave the private record in place for retry. |
| `lose-logout-reply` | Persist sign-out, keep the original enrollment marker and fail the reply. A retry cannot re-enroll or infer successful logout. |
| `slow-publish-1` | Hold slot 1 activation for 2.6 seconds before binding sockets. |
| `slow-withdraw-1` | Close slot 1 sockets and bridges immediately, then delay confirmation for 2.6 seconds. |
| `fail-withdraw-1` | Fail slot 1 withdrawal with `publisher_failed` and close the entire device. Recovery requires reopening the enrolled identity. |
| `unapproved-1` | Refuse slot 1 activation with `service_approval_required` or withdraw it on the next poll if already active. |
| `renew` | Return `device-next.crt` and `device-next.key` on the next request. Services use `service-s-next.crt` and `service-s-next.key`. |

Peer markers accept indices 1 through 3. Service markers accept slots 1
through 4. Delays release the SDK mutex so the dashboard and other slots
can continue working. If a Service fails withdrawal, no successful receipt
for that publication survives recovery.

A peer loss closes its streams and rotates its app identity incarnation. Monitored control bindings require
ordered event acknowledgement before reuse. Identity loss also retires the
old watch. A normal browser connection closing leaves the peer unchanged.
