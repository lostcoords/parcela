#!/bin/bash
# Only scripts/check-pr-vm may run this as the VM's test service.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO: $BASH_COMMAND"' ERR
export PATH=/usr/local/bin:/usr/bin
mkdir -p /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
[[ $(ls /sys/class/net) == lo && ! -S /run/docker.sock ]]
[[ ! -e /fixture/.git && ! -e /fixture/.jj && ! -e /fixture/.env ]]
[[ $(nproc) == 1 && $(awk '/^MemTotal:/{print $2}' /proc/meminfo) -le 3145728 ]]
ip link set lo up
printf '\nPASS loopback only, no host checkout metadata, one vCPU and at most 3 GiB RAM\n'

mount -t tmpfs -o size=64M,nr_inodes=8192 tmpfs /home
useradd -m reviewer
cd /home/reviewer
# The shell below expands its environment only after dropping privileges.
# shellcheck disable=SC2016
setpriv --reuid=reviewer --regid=reviewer --init-groups --no-new-privs \
    env -i PATH="$PATH" HOME="$PWD" USER=reviewer \
    PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 PARCELA_HTTPS_PORT=32443 \
    prlimit --nproc=128:128 -- bash -euc '
        [[ $EUID != 0 && ! -e .local/state/parcela && $(ulimit -Hu) == 128 ]]
        cp -r /fixture/. .
        sha256sum -c /fixture.sha256
        fallocate -l 1M allowed
        if fallocate -l 65M over-budget 2>/dev/null; then exit 1; fi
        echo "PASS verified fixture, 128-task limit and oversized tmpfs allocation refused"
        parcela --json config set badge false >/dev/null
        parcela --json up --detach --no-share --primary --backend-port 32500 >/dev/null
        cert=$(parcela trust --print)
        [[ $(curl -fsS --max-time 4 --cacert "$cert" https://review.localhost:32443/) == reviewed ]]
        printf "\nPASS pinned page served over verified TLS inside the guest\n"
        echo PARCELA-PREVIEW-READY
        while sleep 1; do
            curl -fsS --max-time 3 --cacert "$cert" https://review.localhost:32443/ >/dev/null
        done
    '
