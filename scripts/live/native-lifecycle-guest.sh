#!/bin/bash
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
[[ $(ls /sys/class/net) == lo && -b /dev/vda && ! -b /dev/vdb ]] || exit 2
serial=$(</sys/block/vda/serial)
[[ $serial =~ ^(lifecycle|headless|device)-(install|reboot|disable|uninstall)$ ]] || exit 2
suite=${BASH_REMATCH[1]}
phase=${BASH_REMATCH[2]}
report_failure() {
    echo "FAILED at $phase line $1"
    journalctl -b --no-pager -n 25 -u parcela-edge -u parcela-issuer -u parcela-review -u parcela-https.socket -u 'parcela-agent-*.service' -u systemd-tmpfiles-setup
    exit 1
}
trap 'report_failure "$LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 NO_COLOR=1
mkdir -p /var/tmp /var/log /var/lib
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
if [[ $phase == install ]]; then
    useradd -m alice
    useradd -m bob
    useradd -m observer
fi
! command -v caddy || exit 1
echo
python -Bu "/native-$suite.py"
sync
echo "PARCELA-${suite^^}-$phase-COMPLETE"
