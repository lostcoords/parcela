# Source and image verification for a private preview

**B11 · Gate E stays closed.** The [Linux x86-64 broker library](../src/review/source.rs)
stages an approved source tree and two verified boot files. The
[KVM proofs](native-review-channel.md) use this path with two synthetic
revisions and a fixed offline recipe. Neither CLI launches a preview.

## Trust and consent

Use an independently provisioned SHA-256 pin for the exact bytes of the
operator's UTF-8 JSON manifest. The installation must authenticate that pin
and protect the files and policy from projects. Hashing a downloaded manifest
and trusting the result would let the same sender select the code and the
policy. Only enable a private repository whose selected files are safe to
disclose to the guest and browser. Use synthetic data. File checks cannot
establish that a repository contains no secrets.

[Manifest::verify](../src/review/source.rs) accepts at most 8 KiB. Unknown
or duplicate fields fail. The version 1 format requires every field below.

| Field | Expected value |
| --- | --- |
| `version` | Integer `1` |
| `account` | UUID of the enrolled review account |
| `repository`, `slug` | Immutable numeric GitHub repository ID and its exact owner/name |
| `scope` | Versioned operator label, such as `shop-web-v1` |
| `root` | One exact relative directory, or an explicit `.` for all files |
| `recipe` | Fixed offline recipe ID in the approved initrd |
| `kernel`, `initrd` | Objects with `bytes` and lowercase `sha256` for the individual boot files |

The scope and recipe are single lowercase DNS labels. The manifest contains
no paths to boot files, launch arguments, environment, or commands. Changing
any field changes the digest used for consent. The guest launcher must
recognize the fixed recipe and fail if it or its dependencies are missing.

## Broker sequence

1. Give `manifest.inputs()` to both inspection and confirmation in the
   [reviewer authority](native-review-authority.md). Render the corresponding
   directory, recipe, and exact revisions on the trusted control site.
2. Reserve the [installation slot](native-review-budget.md) from the returned
   approval before staging anything. On busy, discard the operation.
3. Call `installation.bind(&authority)?.prepare` with the verified manifest,
   launch, reservation and two trusted, pre-opened regular files. The broker
   verifies the durable record belongs to this process, remains reserved,
   and matches the run, account, repository, pull, actor, head, base,
   image and original consent deadline. The immutable launch also binds scope and account. Check the live
   session and decision before and after each object read.
4. The staged result borrows the exact launch and reservation exclusively.
   Call `prepared.before_boot` with the authority and authenticated peer.
   It checks the reservation again, repeats live reviewer and revision
   checks and returns an `Authorized` value. Both steps keep the handles
   private and the reservation cancellable.
5. Call `authorized.start()` immediately before spawn. It checks approval
   on both sides of the durable `Reservation::starting` transition before
   returning any handles. Do not call `starting` again. Monitor Stop and
   `Launch::boot_remaining` while waiting, before spawn and through the
   guest handshake. Starting the emulator also requires the original
   60-second consent deadline to remain valid. A new authority check
   cannot extend that deadline.
6. Only the trusted broker may use those handles. Pass an explicit descriptor
   allowlist to the private sandbox, record the launcher and emulator and
   continue the ordinary authorization and teardown checks. Boot permission
   grants no browser access. Check again before first delivery.

On rejection, drop staged inputs. An unstarted reservation still requires
explicit cancellation. An interruption after the durable start record keeps
the slot occupied until verified cleanup or recovery. Never replay a
decision or retry against a different revision, image or source provider.

## Exact source bytes

The [reader interface](../src/review/source/git.rs) asks only for a commit,
tree or blob by full Git object ID in the approved private repository.
It accepts the uncompressed object body, without the Git header. It
recomputes the Git SHA-1 ID over the object type, decimal length, NUL and
exact bytes. Both commit bodies must match. The reader accepts a single
leading tree header and never requests a parent commit or the base tree.
A signature header is treated as metadata. This check does not authenticate
a signer.

Starting at the head tree, verify raw directory entries in Git order.
An explicit subdirectory requires the ancestor trees to prove its identity.
Their sibling names and object IDs are visible to the verifier. Only blobs
inside the selected directory are requested. Never resolve a branch,
interpret repository configuration, invoke Git, apply attributes or
filters, fetch external content, create a checkout or execute project code
on the host.

| Input | Maximum |
| --- | ---: |
| Kernel / initrd | 32 MiB / 384 MiB |
| Commit / tree / total metadata | 128 KiB / 256 KiB / 2 MiB |
| Tree entries including examined ancestors and repeated subtrees | 1,024 |
| Source files / file bytes / total file contents | 512 / 2 MiB / 16 MiB |
| Exported path depth / path bytes / component bytes | 32 / 1,024 / 255 |

Only nonempty directories and regular files with Git modes `100644` or
`100755` qualify. Reject links, submodules, malformed trees, duplicate or
case-aliased names, traversal, absolute paths, control characters, names
outside printable ASCII and reserved metadata names. Reject Git LFS pointer
headers. The proof intentionally supports a restricted subset of Git trees.

The [installation client](native-review-github.md#source-reads) checks
the private repository before reading source and again after every object.
GitHub returns visibility separately from Git bytes, so these checks cannot
form an atomic snapshot. Never guess missing bytes or omit signature headers. Enforce each
request's byte limit while receiving and decompressing the data. Honor the
absolute `CLOCK_BOOTTIME` deadline and stop on cancellation. A blocked
reader cannot extend consent.
The verifier checks returned lengths, identity, visibility and time again.
It cannot interrupt a synchronous adapter that ignores those requirements.
No source reader receives a user OAuth credential from the authority.

## Descriptor format and isolation

The source file starts with `PARCELA1\n` followed by records in bytewise
relative-path order. Each record contains two unsigned big-endian 32-bit
lengths for path and contents, one executable flag byte (0 or 1), the
path and the exact file bytes. The selected directory becomes the root.
No history, commit messages, author details or environment accompany it.
The broker's in-memory snapshot records the run, repository, revisions,
scope, selected tree, recipe, image pin, file count, total framed size and
SHA-256 of this file. Never log the bytes or copy them into audit state.

The [seal step](../src/review/source/sealed.rs) requires Linux memfd
creation with `MFD_NOEXEC_SEAL`, write, resize and seal protections, and a
trusted `/proc/self/fd`. Set owner-read mode before copying any bytes.
Reopen read-only, verify the inode, mode, seals and length, discard the
writable handle, then hash the sealed bytes through the read-only one.
All three descriptors are close-on-exec. There is no temporary-file fallback.
The source is a byte stream. Its SHA-256 travels separately from its bytes.

## Executing the offline fixture

The [host test driver](../examples/native_review/vm.rs) resolves the emulator
and opens a private socket pair while the slot is still reserved. A blocking
worker stages the three sealed files, checks approval and persists the start
record. The driver continues polling Stop until that worker returns. It
checks the pending Stop and absolute deadline again just before fork. The
Bubblewrap child checks `CLOCK_BOOTTIME` before exec and clears
close-on-exec for those three files. The private
channel uses stdin. Bubblewrap consumes the explicit file descriptors with
`--ro-bind-data` and gives QEMU read-only copies at fixed paths. Replacing
the original files cannot redirect a boot. No source directory is mounted.

QEMU loads the pinned kernel and initrd. It supplies the source bytes as
the firmware item `opt/parcela/source` and the digest as a kernel argument.
The [init script](../scripts/live/native-review-channel-init.sh) opens
the firmware file read-only as descriptor 3, drops groups and capabilities
and enters a clean environment under UID and GID 1501 with no new
privileges. Only the [unprivileged launcher](../examples/native-review-guest.rs)
reads and parses the bytes. It checks for empty, private scratch in the
RAM-backed guest, verifies the descriptor target and bounds the read. It
closes that descriptor before launching any application process.

The [record parser](../src/review/source/git/bundle.rs) verifies the digest
and the entire record sequence before returning any file. It independently
checks path safety, order, modes, lengths, limits, case aliases and conflicts
between directories and regular files. Before creating anything, the
launcher checks every entry against the selected offline recipe.
All source files must be non-executable. The operator supplies a
manifest with the recipe, source root and image digests.

| Fixture recipe | Required public tree or source files | Guest process |
| --- | --- | --- |
| `python-http-v1` | `app.py` and `data/seed.bin` | Python in isolated mode under the supervisor |
| `static-site-v1` | `index.html` and optional web assets | A fixed server reads the verified tree once and serves exact paths from memory |
| `vite-hmr-v1` | `index.html` and `main.js` | Node with the image's Vite server and disabled project config discovery |

For static sites choose a **public output directory** as the pinned source
root. Every selected file is public to the admitted reviewer. Include
`index.html` at the root. Optional files can use HTML, CSS, JS, MJS, WASM,
PNG, JPG, JPEG, WebP, AVIF, GIF, ICO, SVG, WOFF or WOFF2 with lowercase
extensions. Components can use ASCII letters, digits, hyphens, underscores,
tildes and dots. A leading dot, an unsupported file, or a name requiring
URL escaping rejects the whole site. The existing bundle limits still
apply. No build or dependency installation runs inside this recipe.

Only `/` maps to `/index.html`. All other requests use literal, case-sensitive
paths. Queries do not affect file selection. GET and HEAD return the
asset’s type and length. The server does no path decoding, directory
listing or fallback to HTML. A request cannot select an arbitrary
filesystem path.

The launcher exclusively creates private directories and files under
`/app/source` and refuses links. The image contains the runtime, libraries
and launcher. The guest has loopback, one serial channel and no disk or
network adapter. An operator must pin an image for the selected recipe.
These test images do not supply a general-purpose PR build environment.

The [synthetic repository](../examples/native_review/repository.rs) is
compiled into the trusted test driver as data. Its two Python PRs share a base
commit and differ in their script and binary seed. The exporter selects
`web`. Neither the sibling blob nor the base tree is available. The
[browser test](../tests/fixtures/hmr/check-review.mjs) independently
computes the raw Git object IDs for the offered revision and compares the
script SHA-256, seed identity, UID and initial application state over HTTPS.
The [Vite trial](native-review-channel.md#vite-hot-updates-inside-the-guest)
checks the frontend revision, script digest and live module updates separately.
These reports are evidence from a known test fixture. Never authorize a
launch or accept a guest's identity based on a response from the application.

## Verification and remaining work

```sh
cargo test --offline --locked --features native --lib -- review::source
cargo test --offline --locked --features native --example native-review-guest
```

On 19 December 2026 all 13 source tests passed on Linux x86-64 with the
native build. The [fixtures](../src/review/source/tests.rs) use synthetic raw objects,
a disposable SQLite reservation, an offline reviewer client and actual
Linux seals. They check exact binary output, subtree exclusion and replacing
both original boot files after staging. [Negative cases](../src/review/source/tests/rejection.rs)
exercise changed approvals, identity, hashes, images and peers, session
loss, dismissal, malformed objects, unsupported paths and size limits.

The [four-guest check](native-review-channel.md#evidence-and-limits) ran
both revisions in separate KVM guests with fresh file, database and process
state. The mismatch test uses a deliberately changed digest. The guest
must reject it and accept exactly the same firmware bytes with that bit
restored. Only a complete, valid recipe
and empty scratch allow the diagnostic. The guest never extracts this
test transfer. Negative controls cover unchanged and unrelated hashes,
truncation, oversized input, a modified byte and invalid or unsupported
modes. The [browser test](native-review-authority.md#browser-authorization-and-guest-together)
also checks a fresh PR 43 after killing the PR 42 controller and recovering
its slot.

The preparation script verifies three signed package archives. It trusts
the local kernel, modules and test launcher. It computes the manifest pin
locally for that run. It cannot establish independent operator approval or
protect against the same OS account replacing the runner. GitHub data,
repository contents, reviewer and peer in these KVM checks are synthetic.
A [separate private fixture](native-review-github.md#private-repository-check)
checks live source reads without handing a file to a VM. Still required are
protected provisioning and broker identity, an independently approved launch
from that repository, separate accounts and real device tests.
The [B11 release checks](native-ingress-contract.md#one-execution-path-for-pull-requests)
remain mandatory.
