#!/bin/bash
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
[[ $(ls /sys/class/net) == lo && ! -e /dev/vda ]] || exit 2
trap 'echo "FAILED line $LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1
mkdir -p /var/tmp /var/lib /var/log /usr/local/bin
! command -v caddy || exit 1
export HOME=/root
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
for login in alice bob observer; do useradd -m "$login"; done
# As in the rootless engine guest, start a real user manager and session bus.
systemctl start dbus systemd-logind systemd-user-sessions "user@$(id -u alice).service"
echo
echo "GUEST $(uname -m -r) $(systemctl --version | head -1)"
PYTHON_COLORS=0 python -B /suite.py
echo PARCELA-CUTOVER-COMPLETE
