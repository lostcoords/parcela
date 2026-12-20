#!/bin/bash
# Only a networkless, disposable Parcela systemd guest.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO"; journalctl -b --no-pager -n 16 -u parcela-edge -u parcela-issuer' ERR
export PATH=/usr/local/bin:/usr/bin:/usr/sbin HOME=/root PARCELA_NO_TRUST=1
unset PARCELA_NO_UPDATE DO_NOT_TRACK
mkdir -p /var/tmp /var/log /var/lib /usr/local/bin
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko /dummy.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
# No NIC or host network. Give failed DNS, TCP and UDP attempts somewhere
# to go so they increment a counter, even if the caller ignores the error.
if [[ ! -d /sys/class/net/dummy0 ]]; then ip link add dummy0 type dummy; fi
echo 0 >/proc/sys/net/ipv6/conf/dummy0/router_solicitations
ip addr add 192.0.2.1/24 dev dummy0
ip -6 addr add 2001:db8::1/64 nodad dev dummy0
ip link set dummy0 up
ip route add default dev dummy0
ip -6 route add default dev dummy0
sed -i 's/^hosts:.*/hosts: files dns/' /etc/nsswitch.conf
printf 'nameserver 192.0.2.53\noptions attempts:1 timeout:1\n' >/etc/resolv.conf
useradd -m alice
# Remove tools from the filesystem, including systemd's default search path
# and the account agent's clean PATH. Only the root test driver gets Python.
install -m700 /usr/bin/python3 /root/observer
install -m700 /usr/bin/ss /root/listeners
rm -f /usr/bin/{python*,idle*,pydoc*,openssl,curl*,ps,ss,pacman*,pacstrap,makepkg*}
for tool in caddy nginx apachectl haproxy openssl node npm bun ruby gem python python3 lsof ps ss curl wget \
            pacman makepkg apt dnf brew mise cargo git jj docker podman tailscale ssh sudo; do
    if command -v "$tool"; then echo "unexpected $tool"; exit 1; fi
done
echo
echo "GUEST $(uname -m -r) $(systemctl --version | head -1)"
/root/observer -Bu /root/native-core.py
echo PARCELA-CORE-COMPLETE
