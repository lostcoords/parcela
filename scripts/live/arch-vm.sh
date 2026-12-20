#!/bin/bash
# Shared bootstrap for Linux-only VM checks. Only signed packages
# and trusted fixture files are staged. The caller can add a fixture to
# $root before running the machine. Never run a check script as host root.
set -euo pipefail
: "${base:?}" "${guest:?}"
[[ $EUID != 0 ]] || exit 2
tmp=$(mktemp -d -t parcela-vm.XXXXXXXX)
# The bootstrap has read-only certificate directories.
discard_guest() {
    chmod -R u+rwX "$tmp" && rm -r -- "$tmp"
}
trap discard_guest EXIT
# Only the guests that accept an explicit archive can use one. Refuse the
# wrong release variant before unpacking guest inputs or starting a build.
case "${guest##*/}" in
    native-core.sh|native-trust.py|native-browser.sh|native-budget.sh|native-suspend.py|native-cutover-guest.sh)
        archive_features=native ;;
    native-lifecycle-guest.sh)
        # The device suite shares this init script but always uses
        # its own synthetic transport.
        case ${suite:-} in
            lifecycle) archive_features=native ;;
            headless) archive_features=native-lan,native-tailnet ;;
            *) vm_archive= ;;
        esac ;;
    native-guest.sh|native-lan-installed.sh|native-live-device-guest.sh)
        archive_features=native-lan,native-tailnet ;;
    *) vm_archive= ;;
esac
if [[ -n $vm_archive ]]; then
    "$base/scripts/package-native" --verify "$vm_archive" --features "$archive_features" \
        --extract-to "$tmp/verified" >/dev/null
    if [[ ${guest##*/} == native-lifecycle-guest.sh ]] && cmp -s "${previous:?}" "$tmp/verified/parcela"; then
        echo "The previous native binary must differ from the candidate" >&2
        exit 2
    fi
    sha256sum "$vm_archive"
fi
kernel=${KERNEL:-/usr/lib/modules/$(uname -r)/vmlinuz}
[[ -r $kernel && -r /dev/kvm && -w /dev/kvm ]] || {
    echo 'Need a readable KERNEL and access to /dev/kvm' >&2
    exit 2
}
export GNUPGHOME=$tmp/gpg
root=$tmp/root
mkdir -m700 "$GNUPGHOME" "$root"
gpg --batch --dearmor -o "$tmp/arch.gpg" /usr/share/pacman/keyrings/archlinux.gpg
for package in "$@"; do
    gpgv --keyring "$tmp/arch.gpg" "$package.sig" "$package"
done
# Keep host staging private while preserving access to packaged libraries
# for the guest's unprivileged project and browser users, even under umask 077.
(
    umask 022
    bsdtar -xf "$1" -C "$root" --strip-components=1 --no-same-owner --exclude 'root.x86_64/var'
    for package in "${@:2}"; do
        bsdtar -xf "$package" -C "$root" --no-same-owner
    done
)
if [[ $guest == "$base/scripts/live/native-"* ]]; then
    (
        cd "$base"
        if [[ $guest == "$base/scripts/live/native-review-roles.py" ]]; then
            # This guest uses only the private-ingress libtest driver.
            exit 0
        fi
        if [[ $guest == "$base/scripts/live/native-lifecycle-guest.sh" && ${suite:-} == device ]]; then
            # shellcheck source=scripts/live/native-device-build.sh
            source "$base/scripts/live/native-device-build.sh"
            exit 0
        fi
        if [[ -n $vm_archive ]]; then
            install -Dm755 "$tmp/verified/parcela" "$root/opt/parcela/staging/parcela"
            cmp "$tmp/verified/parcela" "$root/opt/parcela/staging/parcela"
            exit 0
        fi
        features=native
        if [[ $guest == "$base/scripts/live/native-lan-installed.sh" ]]; then features=native-lan; fi
        if [[ $guest == "$base/scripts/live/native-lifecycle-guest.sh" && ${suite:-} == headless ]]; then
            features=native-headless
        fi
        build=(cargo build --locked --features "$features" --bin parcela)
        profile=debug
        if [[ ${native_release:-0} == 1 ]]; then
            build+=(--release)
            profile=release
        fi
        "${build[@]}"
        install -Dm755 "${CARGO_TARGET_DIR:-target}/$profile/parcela" "$root/opt/parcela/staging/parcela"
    )
else
    (
        cd "$base"
        cargo build --locked
        install -m755 "${CARGO_TARGET_DIR:-target}/debug/parcela" "$root/usr/local/bin/parcela"
    )
    install -m755 "$(command -v caddy)" "$root/usr/local/bin/caddy"
fi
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
# No default devices, host mounts or network adapters. The handoff test
# explicitly adds a disposable task disk. The base filesystem is RAM only.
pack_guest() (
    cd "$root"
    find . -path ./var -prune -o -path ./usr/share/locale -prune -o -readable -print0 |
        cpio --quiet --null -o -H newc --owner=0:0 >"$tmp/root.cpio"
)

# /proc/uptime is monotonic across wall-clock changes and includes suspend.
boot_centiseconds() {
    local uptime
    read -r uptime _ </proc/uptime
    echo "$((10#${uptime/./}))"
}

# Device guests retain browser profiles or an old binary for a staged
# upgrade. Size the image and QEMU's file limit from the same byte count.
guest_disk_limit() {
    local mib=128
    if [[ $1 == device-* && ( -f "$root/previous-device" || -f "$root/suite/native-device-browser.mjs" ) ]]; then
        mib=256
    fi
    echo "$((mib * 1024 * 1024))"
}

run_guest() {
    local seconds=$1 cpus=$2 output=${3:-$tmp}
    # A writable raw disk requires a file limit covering its final offset.
    local file_limit=1048576
    local -a disk=() qmp_driver=() console=(-serial stdio -machine accel=kvm)
    local marker=
    if [[ -n ${5:-} ]]; then
        [[ $5 =~ ^[a-z]+-[a-z]+$ && -f task.raw ]] || return 2
        file_limit=$(guest_disk_limit "$5")
        [[ $(stat -c '%s' task.raw) -le $file_limit ]] || return 2
        disk=(-drive "file=task.raw,format=raw,if=none,id=task"
              -device "virtio-blk-pci,drive=task,serial=$5")
        if [[ ${mode:-} == --mac-client && $5 == device-* ]]; then
            [[ -p browser.in && -p browser.out ]] || return 2
            disk+=(-chardev "pipe,id=brave,path=browser" -device virtio-serial-pci
                   -device "virtserialport,chardev=brave,name=parcela.test-brave")
        fi
        if [[ ${mode:-} == --review-vm && ${review_suspend:-0} == 1 ]]; then
            [[ $5 == device-install ]] || return 2
            qmp_driver=(python3 -IB "$base/scripts/live/native-s3.py" review)
            console=()
            marker=' parcelareviewsuspend'
        fi
        # Recheck the remaining lease immediately before launching the VM.
        local remaining
        remaining=$((${6:?missing task deadline} - $(boot_centiseconds)))
        ((remaining>0)) || return 75
        if ((remaining<seconds*100)); then
            printf -v seconds '%d.%02d' "$((remaining/100))" "$((remaining%100))"
        fi
    fi
    env -i PATH="$PATH" HOME="$tmp" timeout -k 3 "$seconds" "${qmp_driver[@]}" \
        setpriv --pdeathsig KILL prlimit --fsize="$file_limit:$file_limit" -- \
        qemu-system-x86_64 -nodefaults -nic none -display none "${console[@]}" \
        -no-reboot -pidfile "$output/qemu.pid" -cpu host -m "${guest_memory_mb:-3072}" -smp "$cpus" \
        -kernel "$kernel" -initrd "$tmp/root.cpio" \
        -append "console=ttyS0${4:+ parcelacount=$4} quiet panic=1 parcelavm$marker systemd.firstboot=no systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no" \
        "${disk[@]}" </dev/null >"$output/log" 2>&1
}
