#!/bin/bash
# Shared only by trusted review test drivers. Call with the signed Arch
# bootstrap, Python and OpenSSL packages. Leave a private RAM-only boot
# recipe for the fixture in the current directory, never a checkout mount.
set -euo pipefail
[[ $# == 3 && $EUID != 0 && $(uname -sm) == "Linux x86_64" ]] || {
    echo "Usage (Linux x86-64, non-root): $0 ARCH_BOOTSTRAP PYTHON_PACKAGE OPENSSL_PACKAGE" >&2
    exit 2
}
[[ ${1##*/} == archlinux-bootstrap-x86_64.tar.zst && ${2##*/} == python-*-x86_64.pkg.tar.zst &&
    ${3##*/} == openssl-*-x86_64.pkg.tar.zst ]] || {
    echo 'Expected the signed bootstrap, Python and OpenSSL packages in order' >&2
    exit 2
}
kernel=/usr/lib/modules/$(uname -r)/vmlinuz
[[ -r $kernel && -r /dev/kvm && -w /dev/kvm && -x /usr/bin/bwrap ]] || {
    echo 'Requires the running kernel, KVM and Bubblewrap' >&2
    exit 2
}
qemu=$(command -v qemu-system-x86_64) || { echo 'Missing QEMU' >&2; exit 2; }
# Support the existing staged, signed Arch emulator packages as well as /usr.
if [[ $qemu == /usr/bin/qemu-system-x86_64 ]]; then
    emulator=/usr
else
    emulator=$(realpath -e "$(dirname "$qemu")/../packages/usr")
fi
[[ -x $emulator/bin/qemu-system-x86_64 && -d $emulator/share/qemu ]] || exit 2

base=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
export PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 PARCELA_CONFIG=/dev/null DO_NOT_TRACK=1
tmp=$(mktemp -d -t parcela-review-channel.XXXXXXXX)
clean_review_image() {
    chmod -R u+rwX "$tmp"
    rm -r -- "$tmp"
}
trap clean_review_image EXIT
export GNUPGHOME=$tmp/gpg
root=$tmp/root
mkdir -m700 "$GNUPGHOME" "$root"
chmod 755 "$root" # The guest UID must be able to traverse its own root.
# Cargo can replace its unqualified example paths during a default build.
# Keep these exact native binaries throughout all cases and recovery checks.
install -m500 "${test_driver:?missing native review driver}" "$tmp/driver"
test_driver="$tmp/driver"
(
    cd "$base"
    install -m755 "${CARGO_TARGET_DIR:-target}/debug/examples/native-review-guest" "$root/launcher"
)
gpg --batch --dearmor -o "$tmp/arch.gpg" /usr/share/pacman/keyrings/archlinux.gpg
for package in "$@"; do
    gpgv --keyring "$tmp/arch.gpg" "$package.sig" "$package"
done
review_recipe=python-http-v1
review_packages=("$2" "$3")
bootstrap_excludes=()
if [[ ${review_vite:-} == yes ]]; then
    review_recipe=vite-hmr-v1
    review_packages=("$3")
    bootstrap_excludes=(--exclude='root.x86_64/usr/lib/python3.*')
fi
(
    umask 022
    bsdtar -xf "$1" -C "$root" --strip-components=1 --no-same-owner "${bootstrap_excludes[@]}" \
        root.x86_64/usr/bin root.x86_64/usr/lib
    for package in "${review_packages[@]}"; do
        bsdtar -xf "$package" -C "$root" --no-same-owner usr/bin usr/lib
    done
    if [[ $review_recipe == vite-hmr-v1 ]]; then
        # shellcheck source=scripts/live/native-review-vite-runtime.sh
        source "$base/scripts/live/native-review-vite-runtime.sh"
    fi
)
for module in inet_diag tcp_diag; do
    file="$(dirname "$kernel")/kernel/net/ipv4/$module.ko.zst"
    if [[ -r $file ]]; then zstd -dc "$file" >"$root/$module.ko"; fi
done
firmware="$(dirname "$kernel")/kernel/drivers/firmware/qemu_fw_cfg.ko.zst"
if [[ -r $firmware ]]; then zstd -dc "$firmware" >"$root/qemu_fw_cfg.ko"; fi
install -m755 "$base/scripts/live/native-review-channel-init.sh" "$root/init"
(
    cd "$root"
    mkdir -p dev proc sys tmp
    ln -s usr/lib lib
    ln -s usr/lib lib64
    ln -s usr/bin bin
    # Omit development tools, Python test data and unrelated commands.
    find . -path ./usr/bin -prune -o -path '*/test' -prune -o -path '*/tests' -prune -o \
        -name '*.a' -prune -o -readable -print0 >"$tmp/files"
    printf '%s\0' ./usr/bin ./usr/bin/{bash,chmod,chown,env,grep,insmod,install,ip,kmod,ls,mount,setpriv} >>"$tmp/files"
    if [[ $review_recipe == vite-hmr-v1 ]]; then
        printf '%s\0' ./usr/bin/node >>"$tmp/files"
    else
        printf '%s\0' ./usr/bin/python3 ./usr/bin/python3.[0-9][0-9] >>"$tmp/files"
    fi
    cpio --quiet --null -o -H newc --owner=0:0 <"$tmp/files" >"$tmp/initrd"
)
install -m400 "$kernel" "$tmp/kernel"
chmod 400 "$tmp/initrd"
# Fixture will hash the sealed copies again immediately before launch.
cd "$tmp"
export PARCELA_TEST_QEMU_USR="$emulator"
PARCELA_TEST_QEMU_HASH=$(sha256sum "$emulator/bin/qemu-system-x86_64" | cut -d' ' -f1)
export PARCELA_TEST_QEMU_HASH
# This synthetic manifest is local evidence only. Neither source revision
# nor recipe selection is supplied by a browser or an application.
cat >manifest.json <<EOF
{"version":1,"account":"00000000-0000-0000-0000-000000000001","repository":1,"slug":"acme/shop",
"scope":"signed-offline-fixture-v1","root":"web","recipe":"$review_recipe",
"kernel":{"bytes":$(stat -c %s kernel),"sha256":"$(sha256sum kernel | cut -d' ' -f1)"},
"initrd":{"bytes":$(stat -c %s initrd),"sha256":"$(sha256sum initrd | cut -d' ' -f1)"}}
EOF
chmod 400 manifest.json
PARCELA_TEST_REVIEW_HASH=$(sha256sum manifest.json | cut -d' ' -f1)
export PARCELA_TEST_REVIEW_HASH
