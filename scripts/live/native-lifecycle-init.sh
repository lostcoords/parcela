#!/bin/bash
# PID 1 of the disposable initramfs. Bind persistent directories before
# systemd reads its units. Nothing under /run, /tmp or /proc survives.
set -Eeuo pipefail
[[ $$ == 1 && $EUID == 0 && $0 == /init ]] || exit 2
export PATH=/usr/bin
mount -t proc proc /proc
grep -qw parcelavm /proc/cmdline || exit 2
mount -t devtmpfs dev /dev
mount -t sysfs sys /sys
[[ $(ls /sys/class/net) == lo && -b /dev/vda && ! -b /dev/vdb ]] || exit 2
phase=$(</sys/block/vda/serial)
case $phase in
    lifecycle-install|headless-install|device-install) mkfs.ext4 -q /dev/vda ;;
    device-reboot|lifecycle-reboot|lifecycle-disable|lifecycle-uninstall|headless-reboot|headless-disable|headless-uninstall) ;;
    *) exit 2 ;;
esac
mkdir /disk
mount -t ext4 -o nodev,nosuid /dev/vda /disk
chmod 700 /disk
for path in /etc /home /var /opt/parcela/bin /usr/local/bin; do
    mkdir -p "$path"
    if [[ $phase == *-install ]]; then
        mkdir -p "/disk${path%/*}"
        cp -a "$path" "/disk$path"
    fi
    mount --bind "/disk$path" "$path"
done
if [[ $phase == lifecycle-reboot ]]; then
    [[ -s /var/lib/parcela/edge/registry.sqlite3-journal ]] || exit 2
fi
exec /usr/lib/systemd/systemd
