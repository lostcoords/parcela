#!/bin/bash
set -euo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
[[ $(ls /sys/class/net) == lo && ! -S /run/docker.sock ]]
ip link set lo up
port=/dev/vport0p1
[[ $(cat /sys/class/virtio-ports/vport0p1/name) == parcela.web ]]
label=$(sed -n 's/.*routefixture=\([abc]\) .*/\1/p' /proc/cmdline)
[[ $label =~ ^[abc]$ ]]
chown nobody "$port"
chmod 600 "$port"
exec setpriv --reuid=nobody --regid=nobody --clear-groups --no-new-privs \
    env -i PATH=/usr/bin python3 -IB /fixture.py "$label"
