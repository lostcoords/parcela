#!/bin/bash
# Staging shared by the systemd installation and the isolated role test.
# shellcheck disable=SC2031
: "${base:?}" "${root:?}" "${tmp:?}"
[[ $root == "$tmp/root" && $tmp == */parcela-vm.* && $EUID != 0 ]] || exit 2
test_driver=$(
    cd "$base"
    cargo test --locked --offline --features private-ingress --lib --no-run --message-format=json |
        python3 -IS -c '
import json,sys
(path,)=[m["executable"] for m in map(json.loads,sys.stdin)
    if m.get("executable") and m["target"]["name"]=="parcela"
    and "lib" in m["target"]["kind"] and m["profile"]["test"]]
print(path)
'
)
for role in service edge; do
    name=review::control::tests::${role}_process
    "$test_driver" --list --exact --ignored "$name" | grep -Fxq "$name: test"
done
if [[ ${mode:-} == --review-vm ]]; then
    name=review::fixture::installed::serve
    "$test_driver" --list --exact --ignored "$name" | grep -Fxq "$name: test"
    (cd "$base" && cargo build --locked --offline --features native --example native-review-channel)
    install -m755 "${CARGO_TARGET_DIR:-$base/target}/debug/examples/native-review-channel" "$root/budget"
fi
install -m755 "$test_driver" "$root/driver"
(cd "$base" && cargo build --locked --offline --features native --example native-review-guest)
(
    image=$root/image
    mkdir -m700 "$image"
    # This helper changes working directory and owns a separate cleanup trap.
    # shellcheck source=scripts/live/native-review-channel-image.sh
    source "$base/scripts/live/native-review-channel-image.sh" "$1" "$2" "$3"
    install -m440 kernel initrd manifest.json "$image/"
)

# shellcheck source=scripts/live/native-browser-runtime.sh
source "$base/scripts/live/native-browser-runtime.sh"
install -m644 "$base/tests/fixtures/hmr/check-control.mjs" "$root/suite/"
install -Dm644 "$base/scripts/live/native-review-channel-app.py" "$root/scripts/live/native-review-channel-app.py"

# QEMU, firmware and Bubblewrap come from the verified guest packages.
# As for Chromium, fill any missing libraries from root-owned Arch files.
[[ -r $root/usr/share/qemu/bios-256k.bin && -x $root/usr/bin/bwrap && -x $root/usr/bin/qemu-system-x86_64 ]] || {
    echo 'Supply signed QEMU, SeaBIOS and Bubblewrap packages for the outer guest' >&2
    exit 2
}
env -i PATH=/usr/bin LD_LIBRARY_PATH="$root/usr/lib" /usr/bin/ldd \
    "$root"/usr/bin/{qemu-system-x86_64,bwrap} >"$tmp/qemu-libs"
if grep 'not found' "$tmp/qemu-libs" >&2; then exit 2; fi
while read -r library; do
    stage "$library" 755
done < <(awk '$2=="=>" && $3 ~ /^\/usr\/lib(64)?\// { print $3 }' "$tmp/qemu-libs" | sort -u)

# Pack dependencies in insertion order for exactly the running kernel.
mkdir "$root/modules"
stage_module() {
    local name=$1 module dependencies dep
    [[ ! -e "$root/modules/$name.ko" ]] || return 0
    module=$(modinfo -F filename "$name")
    [[ $module != '(builtin)' ]] || return 0
    dependencies=$(modinfo -F depends "$name")
    for dep in ${dependencies//,/ }; do stage_module "$dep"; done
    zstd -dc "$module" >"$root/modules/$name.ko"
    echo "$name.ko" >>"$root/modules/order"
}
case $(awk '/^vendor_id/ { print $3; exit }' /proc/cpuinfo) in
    AuthenticAMD) stage_module kvm-amd ;;
    GenuineIntel) stage_module kvm-intel ;;
    *) echo 'Need nested x86 KVM' >&2; exit 2 ;;
esac

