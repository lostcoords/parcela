#!/bin/bash
# Sourced in an isolated staging subshell. No fixture feature, credential,
# alternative issuer or mock adapter is selectable by the actual product.
: "${base:?}" "${tmp:?}" "${root:?}"
[[ $root == "$tmp/root" && $tmp == */parcela-vm.* && $EUID != 0 ]] || exit 2
(
    umask 077
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -subj '/CN=Parcela isolated guest' -days 2 -addext 'basicConstraints=critical,CA:TRUE' \
        -addext 'keyUsage=critical,keyCertSign,cRLSign' \
        -keyout "$root/root/device-root.key" -out "$root/device-root.crt"
)
chmod 644 "$root/device-root.crt"
mkdir "$tmp/source"
tar --exclude=target --exclude=node_modules -cf - Cargo.toml Cargo.lock build.rs LICENSE COPYRIGHT README.md \
    src examples .agents/skills/parcela/SKILL.md docs/app/views/pages/getting-started.html.md \
    auth/passkey transport/tsnet tests/fixtures/embedded | tar -C "$tmp/source" -xf -
# Keep every artifact from the synthetic archive outside the product target.
fixture_target="$base/target/device-vm"
cd "$tmp/source" || exit 1
cp tests/fixtures/embedded/build.rs transport/tsnet/build.rs
openssl x509 -in "$root/device-root.crt" -outform DER -out src/machine/edge/guest.der
python3 - <<'PY'
from pathlib import Path
file = Path("src/machine/edge/device.rs")
code = file.read_text()
for original, staged in [
        ("RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())",
         """let mut store = RootCertStore::empty();
            store.add(include_bytes!("guest.der").to_vec().into()).unwrap();
            store"""),
        # Request an early renewal only in the synthetic build.
        ("dashboard.slot.renewal_due()", "true"),
        ("if retry { 60 } else { 300 }", "if retry { 1 } else { 2 }")]:
    assert code.count(original) == 1, original
    code = code.replace(original, staged)
file.write_text(code)
PY
features=native-tailnet
# Exercise a non-test binary with the additive feature enabled. Without
# the separate staged policy and issuer it can install only an inbox.
if [[ ${mode:-} == --reviews ]]; then features=native-review-vm; fi
if [[ ${mode:-} == --review-vm ]]; then
    features=native-review-vm
    # Use the guest issuer only in this temporary copy. The test provider
    # lives on loopback in a VM without a network adapter. No token leaves it.
    python3 - <<'PY2'
from pathlib import Path
policy = Path("src/machine/policy/review.rs")
gate = 'cfg!(all(test, feature = "native-review-vm"))'
code = policy.read_text()
assert code.count(gate) == 1
policy.write_text(code.replace(gate, 'cfg!(feature = "native-review-vm")'))
path = Path("src/review/authority/https.rs")
before = """RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        )"""
after = """{
            let mut store = RootCertStore::empty();
            store.add(include_bytes!("../../machine/edge/guest.der").to_vec().into()).unwrap();
            store
        }"""
text = path.read_text()
assert text.count(before) == 1
path.write_text(text.replace(before, after))
PY2
fi
cargo build --target-dir "$fixture_target" --locked --offline --features "$features" --bin parcela
install -Dm755 "$fixture_target/debug/parcela" "$root/opt/parcela/staging/parcela"
