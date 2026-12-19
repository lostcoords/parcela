#!/bin/bash
# The only networked guest for the optional real dashboard proof. Nothing
# here configures host networking. Never run this script in a host shell.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] || exit 2
grep -qw parcelalive /proc/cmdline && grep -qw parcelavm /proc/cmdline || exit 2
[[ -b /dev/vda && ! -b /dev/vdb && $(</sys/block/vda/serial) =~ ^device-(install|reboot)$ ]] || exit 2
export PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 NO_COLOR=1
ulimit -c 0
mkdir -p /var/tmp /var/log /var/lib
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in inet_diag tcp_diag failover net_failover virtio_net; do
    if [[ -f /$module.ko ]]; then insmod "/$module.ko"; fi
done
udevadm settle
devices=()
for link in /sys/class/net/*; do
    if [[ ${link##*/} != lo ]]; then devices+=("${link##*/}"); fi
done
[[ ${#devices[@]} == 1 && $(cat "/sys/class/net/${devices[0]}/address") == "52:54:00:97:00:11" ]]
dev=${devices[0]}
ip address add 10.0.2.15/24 dev "$dev"
ip link set "$dev" up
ip route add default via 10.0.2.2
# Do not contact the host gateway, metadata service, LAN or host tailnet.
for dst in 10.0.2.2/32 10.0.0.0/8 169.254.0.0/16 172.16.0.0/12 192.168.0.0/16 100.64.0.0/10; do
    ip route add prohibit "$dst"
done
rm -f /etc/resolv.conf
printf 'nameserver 10.0.2.3\noptions timeout:2 attempts:2\n' >/etc/resolv.conf
if [[ $(</sys/block/vda/serial) == device-install ]]; then
    useradd -m alice
    useradd -m bob
fi
echo 'GUEST booted with one private disk, user networking and no host port'
python -Bu /proof.py
sync
echo PARCELA-LIVE-COMPLETE
