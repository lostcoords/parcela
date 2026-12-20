# Local native archives

Build an unsigned candidate for the [N1 installation check](native-ingress-contract.md#verification-and-operating-budgets).
Only use trusted source snapshots, build tools and caches. Keep the archive on the test rig.
The Caddy release, installer, tap and distribution jobs remain unchanged.

## Build and inspect

Use an unprivileged account with Python 3.9 or later, a native Rust toolchain, a C compiler,
jj and cargo-about 0.9.2. Pre-fetch the locked crate graph with `cargo fetch --locked`
on a builder that permits downloads. The notice scan needs the full metadata cache.
The package command uses frozen Cargo inputs. Build on each target, with x86-64 or arm64
hardware running glibc Linux or macOS. Cross builds are refused.

```sh
core=$(scripts/package-native)
scripts/package-native --verify "$core"
scripts/package-native --verify "$core" --extract-to target/inspect-native
target/inspect-native/parcela --version
```

The last step runs the locally built CLI without installing it. Verification itself never
executes the payload. Extraction requires a new directory. In a jj workspace, the script
records the current snapshot or the single parent of an empty working copy. It checks the
revision again before packaging. For an exported source tree without jj metadata, supply
`--revision` with the full 40-character commit ID. The manifest labels that value
`supplied`. It cannot verify the contents of an export against the commit. Pass
`--revision` to the verifier to require a particular ID.

The default uses only `native`. Linux allows `native-headless`, `native-lan` and
`native-tailnet` as explicit comma-separated features. The last includes user services at boot,
the passkey verifier and the real embedded transport. It requires Go 1.27.5 or later,
cgo and the pinned module cache. Prepare the cache with `go mod download` inside
`transport/tsnet` if necessary. The build disables Go module downloads and verifies
the cache. Use the same feature selection for verification.

```sh
optional=$(scripts/package-native --features native-lan,native-tailnet)
scripts/package-native --features native-lan,native-tailnet --verify "$optional"
```

## Reuse the same archive in Linux guests

On an x86-64 KVM builder, supply the signed Arch inputs and other prerequisites
for each suite. Pass `--archive PATH` first, before `--late` or `--browsers`.
The runner verifies the exact feature set and checksum, prints the archive's SHA-256
and compares the staged executable byte for byte with the verified copy. Keep the
digest with each result. A verification error stops the check. Omitting the option
keeps each suite's usual local build.

| Script | Archive option | Additional arguments |
| --- | --- | --- |
| [`scripts/check-native-core-vm`](native-core-evidence.md) | `--archive "$core"` | Previous native executable, then guest packages |
| [`scripts/check-native-lifecycle-vm`](native-lifecycle-evidence.md#reproduce) | `--archive "$core"` | Compatible previous native executable, then guest packages. Four boots with interrupted recovery |
| [`scripts/check-native-browser-vm`](native-rails-evidence.md) | `--archive "$core"` | Optional [`--late`](native-late-evidence.md), then guest packages |
| [`scripts/check-native-budget-vm`](native-budget-evidence.md) | `--archive "$core"` | Guest packages |
| [`scripts/check-native-suspend-vm`](native-lifecycle-evidence.md) | `--archive "$core"` | Guest packages |
| [`scripts/check-native-cutover-vm`](native-cutover.md) | `--archive "$core"` | Optional `--browsers`, legacy executable, then guest packages |
| [`scripts/check-install-vm`](native-installation.md) | `--archive "$optional"` | Guest packages |
| [`scripts/check-native-lan-vm`](native-lan.md) | `--archive "$optional"` | Optional `--browsers`, then guest packages |

The [live device image builder](native-private-access.md#optional-mac-client-and-disposable-device)
always takes the optional archive as its second positional argument. The separate
synthetic device tests continue to build their own fixtures.

## Inspect the evidence

The command prints a fresh archive path under `target/native-package/`. Keep its adjacent
`.sha256` file. The digest detects changed bytes. Anyone able to replace both files
can produce a matching pair. Treat these as local build records only.

The gzip archive has fixed metadata and five regular files at its root. Only `parcela`
is executable. The verifier checks the host target, selected features, release profile
and payload hashes before writing any files. `provenance.json` records the Cargo and
CLI versions, source revision, compiler and notice tools, input digests and the SHA-256
of `parcela`, `LICENSE`, `COPYRIGHT` and `THIRD_PARTY_NOTICES.txt`. The binary may vary
with compiler, platform and source path. A matching archive digest across hosts is
not a release requirement.

The [candidate notice policy](../scripts/native/about.toml) applies to the selected
host and features. cargo-about groups Rust license texts, omitting private workspace
packages, tests and build dependencies. The script includes root notices, copyright
files and the complete [aws-lc-rs 1.20.0](https://crates.io/api/v1/crates/aws-lc-rs/1.20.0/download)
and [aws-lc-sys 0.48.0](https://crates.io/api/v1/crates/aws-lc-sys/0.48.0/download)
license files. Generic SPDX text alone loses the component attributions.

The notices link to each exact [registry source archive](https://doc.rust-lang.org/cargo/reference/registry-index.html#index-configuration).
This includes the unmodified MPL-2.0 sources of `crypto-glue` 0.2.3 and
`webauthn-attestation-ca`, `webauthn-rs`, `webauthn-rs-core` and `webauthn-rs-proto`
0.6.3 when the optional passkey dependency is linked. See
[Mozilla's guidance on source availability](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)
and [Apache 2.0 section 4](https://www.apache.org/licenses/LICENSE-2.0).
For tailnet builds, the [Go collector](../transport/tsnet/notices) walks the packages
imported with the production tags and appends runtime and module notices.

Run `python3 -m unittest discover -s tests -p test_native_package.py` for the format and
refusal checks. Separately exercise the actual archive on every intended platform.
Packaging alone cannot establish service installation, browser trust, live device
behavior, source availability at distribution time or legal approval. Gate F remains
subject to the [release criteria](native-ingress.md#delivery-and-release-gates).
