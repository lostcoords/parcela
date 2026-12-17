# A private channel to an offline review guest

This Linux experiment uses the fixed [synthetic review](request.json). It never accepts a repository, PR, hostname, service command or target port. There is no host HTTP listener. It makes no DNS changes and needs no login.

```mermaid
flowchart LR
  Harness["Synthetic reviewers"] -->|"Private pipe and socket pair"| A["Controller A"]
  Harness -->|"Separate pipe and socket pair"| B["Controller B"]
  A -->|"Private Unix socket A"| QA["QEMU A"]
  B -->|"Private Unix socket B"| QB["QEMU B"]
  QA -->|"virtio-serial"| WebA["Guest A loopback 32500"]
  QB -->|"virtio-serial"| WebB["Guest B loopback 32500"]
```

The host opens one QEMU socket per VM inside a private temporary directory. It verifies the peer’s Linux UID and child PID before passing that connection to the controller. The controller then enters a network namespace with loopback down. Each unprivileged guest fixture bridges that one channel to the same fixed port on its own loopback interface. No guest has a network adapter, a writable disk or access to a host checkout.

## Run the check

Use an unprivileged Linux x86-64 account with KVM access, unprivileged user and network namespaces, Python 3.12 or newer, and a kernel with built-in virtio PCI and console support. Allow space for two simultaneous 3 GiB guests and the temporary guest filesystem. The shared [Arch VM helper](../../scripts/live/arch-vm.sh) requires the Arch signing keyring, GnuPG, bsdtar, cpio, Cargo, Caddy and QEMU. It builds the CLI and stages Caddy. This check removes both binaries before packing the image.

Supply a matching Arch Linux bootstrap archive and Python package with detached `.sig` files alongside them. The helper checks both signatures. Set `KERNEL` to a trusted kernel image if the running kernel image is unavailable.

```sh
scripts/check-guest-route /path/to/archlinux-bootstrap-x86_64.tar.zst /path/to/python-3.14.10-1-x86_64.pkg.tar.zst
```

The probe denies empty tokens and origins. It also denies mismatched reviewers, owners, bearer secrets, origins, repository IDs, revisions, services, run IDs, generations and expiry. Two simultaneous WebSockets echo masked binary frames. Revocation must close the affected stream within a second while the other continues until its own deadline. A fresh controller rejects both an old token paired with the current grant and an old grant paired with the current token. It must close its stream within a second of being killed. A 60-second host deadline bounds the VM exercise.

Killing the route controller closes the stream. A [Linux guardian](guardian.md) also tears down the disposable guest processes and staging if the harness itself is killed.

## Check the text viewer in Chromium

Run `scripts/check-review-browser` separately. It uses the existing Playwright installation in `docs/node_modules` or a supplied path to that directory. It requires Linux user namespaces with subordinate UID and GID mappings, Python 3.12 or newer, Node and `/usr/bin/chromium`. There is no KVM dependency.

The test starts sandboxed headless Chromium under an unprivileged user with private temporary storage, a private process tree and all network interfaces down. Playwright intercepts navigations. A trusted driver connects each browser context to its own reviewer controller. Private socket pairs supply synthetic HTTP responses in place of VMs. No request reaches DNS, a host listener or a live account.

Two reviewers see their own text, get denied when opening each other's addresses and keep separate cookie jars. The controller drops guest cookies, redirects and headers. A third fixture returns a script and the controller closes that channel without delivering the script. The driver explicitly closes the revoked browser context, verifies a fresh one cannot reopen its address and checks the other reviewer still has access.

### Connect Chromium to real guests

Run this combined check with the VM and browser prerequisites above. The last argument defaults to the repository’s trusted `docs/node_modules` directory.

```sh
scripts/check-review-vm-browser /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/python-3.14.10-1-x86_64.pkg.tar.zst docs/node_modules
```

```mermaid
flowchart LR
  A["Reviewer A tab"] --> Driver["Trusted Playwright driver"]
  B["Reviewer B tab"] --> Driver
  Driver -->|"Anonymous pipes"| Broker["Host review controller"]
  Broker -->|"Private channel A"| VM1["Guest A, port 32500"]
  Broker -->|"Private channel B"| VM2["Guest B, port 32500"]
```

The browser and guest harness run in separate PID and mount namespaces. Chromium runs with its sandbox enabled and all network interfaces down. Playwright intercepts navigation to temporary `.invalid` origins. The driver sends only the test session, origin and path to the controller. Only fixed text or a denial comes back. The KVM guests each receive exactly two approved reads, verified independently on their serial consoles. Both reject unexpected request headers. A third, synthetic channel supplies the script rejection case.

Revocation closes the affected channel. The driver closes that browser context and confirms that reopening its origin fails while the second guest still answers. The coordinator ties both process trees to its lifetime. The VM guardian bounds guest lifetime and discards private staging. No browser port, DNS record, account, external credential or host CA is needed.

These tests use synthetic reviewer identities, a trusted driver and fixed text. They do not exercise a production HTTP gateway, browser TLS, or the safety of rendering arbitrary HTML. Host mount namespaces have private temporary directories, but the visible host filesystem is not a hardened guest image. Revocation cannot erase content a reviewer has already saved.

## What remains before exposing reviews

- The harness issues random, in-memory credentials for synthetic principals. Its private control pipe assumes a trusted test driver. Never expose this Python IPC protocol to clients. Real reviews need authenticated identities, durable human approval, a trusted binding between image and revision, and checks for changed permissions and commits.
- Only a fixed text response leaves the controller. It drops guest cookies and other headers and accepts no active content. Arbitrary HTML needs a separately isolated browser with restricted networking, a separate site and an authenticated HTTP gateway.
- The channel supports one connection and a small WebSocket exchange. Production needs bounded multiplexing, flow control, independent heartbeat expiry, hostile-input handling and crash-safe cleanup. The check trusts the guest fixture. It never runs PR code.
