#!/bin/bash
# Only scripts/check-load-vm may run this as the VM's test service.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED at $LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin
count=$(sed -n 's/.* parcelacount=\([124]\) .*/\1/p' /proc/cmdline)
[[ -n $count && $(ls /sys/class/net) == lo ]]
ip link set lo up
for ((i=1; i<=count; i++)); do
    echo "127.0.0.1 w$i-review.localhost" >>/etc/hosts
done
mkdir -p /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
mount -t tmpfs -o size=128M tmpfs /home
useradd -m reviewer
cd /home/reviewer
setpriv --reuid=reviewer --regid=reviewer --init-groups --no-new-privs \
    env -i PATH="$PATH" HOME="$PWD" USER=reviewer JJ_USER=Reviewer JJ_EMAIL=reviewer@example.test \
    PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 PARCELA_HTTPS_PORT=32443 \
    prlimit --nproc=256:256 -- python -I /load.py "$count"
