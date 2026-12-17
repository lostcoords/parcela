# Worktree capacity on one KVM host

Four tiny worktrees served distinct HTTPS pages concurrently in a single 3 GiB VM.
For two worktrees, two separate guests roughly doubled the resident host memory.
Only share a guest when **each writer may read and modify every other checkout**
under the same owner, trust policy and credentials. Use a fresh guest for an
untrusted revision. See the [placement rules](sandbox-design.md).

## One measured run

This was a local test on an AMD Ryzen 7 5800X running Linux 7.2.11 with KVM,
QEMU 11.1.4, Caddy 2.11.7 and a debug build of Parcela 0.11.0. Each row ran
with two vCPUs in total. The last row booted both guests in parallel.

| Guests × active worktrees | Launch to all URLs ready | First start per guest | Restart per guest | Guest service growth | Total QEMU RSS |
|---|---:|---:|---:|---:|---:|
| 1 × 1 | 3.14 s | 0.53 s | 0.38 s | 33 MiB | 1,995 MiB |
| 1 × 2 | 3.89 s | 0.87 s | 0.83 s | 49 MiB | 1,993 MiB |
| 1 × 4 | 4.32 s | 1.58 s | 1.56 s | 81 MiB | 2,005 MiB |
| 2 × 1 | 3.99 s | 0.54 / 0.59 s | 0.37 / 0.38 s | 34 / 36 MiB | 3,968 MiB |

Launch time includes boot, fixture creation and checking every HTTPS response.
It excludes building Parcela and packing the shared RAM image. The host polls
every 50 ms. Each guest starts its worktrees in sequence, leaves them running
together and verifies every route. Restart measures the same sequence after
stopping the environments inside the same guest.

The service column measures the guest test unit's cgroup `memory.current`
increase from just before the first start through TLS verification. It includes
file cache. Host RSS includes the guest kernel and the unpacked RAM filesystem.
These columns overlap. RSS fluctuates and can grow toward the full guest
allocation plus overhead. Reserve the full budget when admitting work.

This sample measures a static file per environment. There is no compiler,
database, agent, external ingress or sustained request load. Repeat with a
representative application and measure peak memory and latency under load
before sizing a worker pool. Four was the largest case tested.

## Reproduce

Use the [disposable VM prerequisites](README.md#exercise-a-disposable-preview),
Bash 5, a kernel with cgroup v2 memory accounting and enough headroom for two
3 GiB guests plus host and staging overhead. Supply matching signed Arch Linux
packages and their adjacent `.sig` files. Additional signed dependencies can
follow the Jujutsu package. Run from a trusted checkout with Cargo dependencies
already cached.

```sh
CARGO_NET_OFFLINE=true scripts/check-capacity-vm \
  /path/to/archlinux-bootstrap-x86_64.tar.zst \
  /path/to/lsof-VERSION-x86_64.pkg.tar.zst \
  /path/to/git-VERSION-x86_64.pkg.tar.zst \
  /path/to/jujutsu-VERSION-x86_64.pkg.tar.zst \
  /path/to/zlib-ng-VERSION-x86_64.pkg.tar.zst
```

The VM has loopback only, no host mounts and no persistent disk. An unprivileged
guest user creates a synthetic Git repository and linked worktrees. Each service
seeds its own `PARCELA_DATA_DIR` with a distinct boot and tree marker. Requests
to `https://w1-review.localhost:32443/` and its siblings use the guest CA
directly. The test checks the next sibling while stopping each tree and replaces
the seed before restarting. Every URL must still serve its original data.
All guest state disappears on poweroff.
