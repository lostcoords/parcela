#!/bin/bash
# Shared bootstrap for Linux-only VM checks. Only signed packages
# and trusted fixture files are staged. The caller can add a fixture to
# $root before running the machine. Never run a check script as host root.
set -euo pipefail
: "${base:?}" "${guest:?}"
[[ $EUID != 0 ]] || exit 2
kernel=${KERNEL:-/usr/lib/modules/$(uname -r)/vmlinuz}
[[ -r $kernel && -r /dev/kvm && -w /dev/kvm ]] || {
    echo 'Need a readable KERNEL and access to /dev/kvm' >&2
    exit 2
}
tmp=$(mktemp -d -t parcela-vm.XXXXXXXX)
# The bootstrap has read-only certificate directories.
discard_guest() {
    chmod -R u+rwX "$tmp" && rm -r -- "$tmp"
}
trap discard_guest EXIT
export GNUPGHOME=$tmp/gpg
root=$tmp/root
mkdir -m700 "$GNUPGHOME" "$root"
gpg --batch --dearmor -o "$tmp/arch.gpg" /usr/share/pacman/keyrings/archlinux.gpg
for package in "$@"; do
    gpgv --keyring "$tmp/arch.gpg" "$package.sig" "$package"
done
bsdtar -xf "$1" -C "$root" --strip-components=1 --no-same-owner --exclude 'root.x86_64/var'
for package in "${@:2}"; do
    bsdtar -xf "$package" -C "$root" --no-same-owner
done
(
    cd "$base"
    cargo build --locked
    install -m755 "${CARGO_TARGET_DIR:-target}/debug/parcela" "$root/usr/local/bin/parcela"
)
install -m755 "$(command -v caddy)" "$root/usr/local/bin/caddy"
install -m755 "$guest" "$root/check"
ln -s /usr/lib/systemd/systemd "$root/init"
cat >"$root/etc/systemd/system/parcela-check.service" <<'UNIT'
[Unit]
After=basic.target
SuccessAction=poweroff-force
FailureAction=poweroff-force

[Service]
Type=oneshot
StandardOutput=file:/dev/console
StandardError=inherit
ExecStart=/check
UNIT
# No disks, host mounts, input devices or network adapters. Poweroff
# discards the in-memory filesystem even when the guest test fails.
pack_guest() (
    cd "$root"
    find . -path ./var -prune -o -path ./usr/share/locale -prune -o -readable -print0 |
        cpio --quiet --null -o -H newc --owner=0:0 >"$tmp/root.cpio"
)

run_guest() {
    local seconds=$1 cpus=$2 output=${3:-$tmp}
    env -i PATH="$PATH" HOME="$tmp" timeout -k 3 "$seconds" \
        setpriv --pdeathsig KILL prlimit --fsize=1048576:1048576 -- \
        qemu-system-x86_64 -nodefaults -nic none -display none -serial stdio \
        -no-reboot -pidfile "$output/qemu.pid" -machine accel=kvm -cpu host -m 3072 -smp "$cpus" \
        -kernel "$kernel" -initrd "$tmp/root.cpio" \
        -append "console=ttyS0${4:+ parcelacount=$4} quiet panic=1 parcelavm systemd.firstboot=no systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no" \
        </dev/null >"$output/log" 2>&1
}
