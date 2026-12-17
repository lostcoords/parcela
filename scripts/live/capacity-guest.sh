#!/bin/bash
# Only scripts/check-capacity-vm may run this as the VM's test service.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED at $LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin
count=$(sed -n 's/.* parcelacount=\([124]\) .*/\1/p' /proc/cmdline)
[[ -n $count && $(ls /sys/class/net) == lo ]]
ip link set lo up
mkdir -p /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
mount -t tmpfs -o size=128M tmpfs /home
useradd -m reviewer
cd /home/reviewer
setpriv --reuid=reviewer --regid=reviewer --init-groups --no-new-privs \
    env -i PATH="$PATH" HOME="$PWD" USER=reviewer JJ_USER=Reviewer JJ_EMAIL=reviewer@example.test \
    PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 PARCELA_HTTPS_PORT=32443 \
    prlimit --nproc=256:256 -- bash -Eeuo pipefail -s -- "$count" <<'GUEST'
trap 'echo "FAILED at $LINENO"' ERR
[[ $EUID != 0 ]]
count=$1
boot=$(</proc/sys/kernel/random/boot_id)
cg=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
jj git init --colocate source
cd source
cat >parcela.yaml <<'YAML'
version: 1
project: review
services:
  web:
    http: {healthcheck: /}
    command: |
      set -eu
      mkdir -p "$PARCELA_DATA_DIR"
      if [ ! -f "$PARCELA_DATA_DIR/index.html" ]; then
        cp marker "$PARCELA_DATA_DIR/index.html"
      fi
      exec caddy file-server --root "$PARCELA_DATA_DIR" --listen 127.0.0.1:$PORT
YAML
jj commit -m 'test: fixture'
# Leave the Git checkout as the source of linked worktrees.
mv .jj ../metadata
parcela --json config set badge false >/dev/null
for ((i=1; i<=count; i++)); do
    parcela create "w$i" --directory "$HOME/w$i" >/dev/null
    echo "$boot/w$i" >"$HOME/w$i/marker"
done
[[ $(git worktree list --porcelain | grep -c '^worktree ') == $((count+1)) ]]

verify() {
    local url=https://w$1-review.localhost:32443/
    [[ $(curl -fsS --max-time 4 --cacert "$cert" "$url") == "$boot/w$1" ]]
}
start_all() {
    local start=$EPOCHREALTIME i
    for ((i=1; i<=count; i++)); do
        parcela -C "$HOME/w$i" up --no-share --detach --backend-port "$((32500+i))" >/dev/null
    done
    cert=$(parcela -C "$HOME/w1" trust --print)
    for ((i=1; i<=count; i++)); do verify "$i"; done
    seconds=$(awk -v start="$start" -v end="$EPOCHREALTIME" 'BEGIN {printf "%.3f", end-start}')
}
stop_all() {
    for ((i=1; i<=count; i++)); do
        parcela -C "$HOME/w$i" down >/dev/null
        if ((i<count)); then verify "$((i+1))"; fi
        echo replaced >"$HOME/w$i/marker"
    done
}
before=$(<"$cg/memory.current")
start_all
after=$(<"$cg/memory.current")
printf '\nMEASURE trees=%d cold_s=%s service_delta_kib=%d\n' "$count" "$seconds" "$(((after-before)/1024))"
# Hold every URL live while the host samples both guests together.
sleep 3
echo END_READY
stop_all
start_all
stop_all
printf '\nPASS trees=%d restart_s=%s\n' "$count" "$seconds"
GUEST
