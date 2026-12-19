#!/bin/bash
# A private virtual cable joins the guest and its visitor namespace.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO"; journalctl -b --no-pager -n 18 -u parcela-edge -u parcela-issuer -u avahi-daemon' ERR
export PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1
mkdir -p /var/tmp /var/log /var/lib /usr/local/bin
chmod 1777 /tmp /var/tmp
[[ $(ip -o link show | wc -l) == 1 ]]
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko /veth.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
ip netns add visitor
ip link add office type veth peer name phone netns visitor
ip addr add 192.168.52.1/24 dev office
ip link set office multicast on up
ip -n visitor link set lo up
ip -n visitor addr add 192.168.52.2/24 dev phone
ip -n visitor addr add 192.168.52.3/24 dev phone
ip -n visitor link set phone multicast on up
systemd-sysusers avahi.conf
systemctl start avahi-daemon
useradd -m alice
useradd -m bob
cat >/etc/lan.yaml <<'YAML'
schema: 1
local: {port: 32443}
lan: {interface: office, address: 192.168.52.1, prefix: 24}
accounts:
  - {login: alice, allow_lan: true}
  - {login: bob}
YAML
echo
echo "GUEST $(uname -m -r) $(systemctl --version | head -1)"
/opt/parcela/staging/parcela install --policy /etc/lan.yaml >/run/initial
[[ $(ss -H -ltn 'sport = :32443' | wc -l) == 2 ]]
PYTHON_COLORS=0 python -Bu /root/native-lan-installed.py
echo PARCELA-LAN-COMPLETE
