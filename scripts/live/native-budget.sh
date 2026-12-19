#!/bin/bash
# Disposable RAM-only guest. No host accounts or trust store.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO"; journalctl -b --no-pager -n 20 -u parcela-edge -u parcela-issuer' ERR
export PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1
mkdir -p /var/tmp /var/log /var/lib /usr/local/bin
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
useradd -m alice
useradd -m bob
/opt/parcela/staging/parcela install --account alice --account bob --max-runs 2 --streams 32 \
    --port 32443 --backend-first 28000 --backend-last 28100 >/run/installation
edge=$(systemctl show -P MainPID parcela-edge)
[[ $edge -gt 1 && $(stat -c %U /proc/"$edge") == parcela-edge ]]
echo
python -u /native-budget.py "$edge"
[[ $edge == "$(systemctl show -P MainPID parcela-edge)" ]]
parcela uninstall >/run/uninstall
[[ $(ss -H -ltn 'sport = :32443' | wc -l) == 0 ]]
echo PARCELA-BUDGET-COMPLETE
