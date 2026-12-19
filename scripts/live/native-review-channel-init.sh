#!/usr/bin/bash
# Trusted initramfs only. RAM-backed filesystem, no login and no system services.
set -eu
[[ $$ == 1 && $EUID == 0 ]] || exit 2
export PATH=/usr/bin
mount -t proc proc /proc
grep -qw parcela_review_fixture /proc/cmdline || exit 2
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
for module in /inet_diag.ko /tcp_diag.ko /qemu_fw_cfg.ko; do
    if [[ -e $module ]]; then insmod "$module"; fi
done
ip link set lo up
[[ $(ls /sys/class/net) == lo && -c /dev/vport0p1 ]] || exit 2
install -d -m700 -o1501 -g1501 /runtime /app
chown 1501:1501 /dev/vport0p1
chmod 600 /dev/vport0p1
# Open the read-only firmware item before dropping privileges. No
# privileged process reads, parses or extracts its contents.
exec 3</sys/firmware/qemu_fw_cfg/by_name/opt/parcela/source/raw
# Run both sides of the supervised service as an unprivileged guest UID.
exec /usr/bin/setpriv --reuid=1501 --regid=1501 --clear-groups --no-new-privs \
    --bounding-set=-all /usr/bin/env -i PATH=/usr/bin HOME=/app /launcher
