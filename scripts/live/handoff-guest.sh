#!/bin/bash
# The host provides one synthetic task disk. Never run this on the host.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED at $LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin
[[ $(ls /sys/class/net) == lo && -b /dev/vda && ! -b /dev/vdb ]]
serial=$(</sys/block/vda/serial)
[[ $serial =~ ^(alpha|beta|expiry)-(edit|resume)$ ]]
task=${BASH_REMATCH[1]}
phase=${BASH_REMATCH[2]}
ip link set lo up
mkdir -p /task /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
useradd -m reviewer
if [[ $phase == edit ]]; then
    mkfs.ext4 -q /dev/vda
fi
mount -t ext4 -o nodev,nosuid /dev/vda /task
chown reviewer:reviewer /task
cd /task
setpriv --reuid=reviewer --regid=reviewer --init-groups --no-new-privs \
    env -i PATH="$PATH" HOME=/home/reviewer USER=reviewer JJ_USER=Reviewer JJ_EMAIL=reviewer@example.test \
    PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1 PARCELA_HTTPS_PORT=32443 \
    prlimit --nproc=256:256 -- bash -Eeuo pipefail -s -- "$task" "$phase" <<'GUEST'
trap 'echo "FAILED at $LINENO"' ERR
[[ $EUID != 0 && ! -e $HOME/.local/state/parcela ]]
task=$1
phase=$2
boot=$(</proc/sys/kernel/random/boot_id)
parcela config set badge false >/dev/null
if [[ $phase == edit ]]; then
    jj git init --colocate source
    cd source
    echo reviewed >page
    cat >parcela.yaml <<'YAML'
version: 1
project: review
services:
  web:
    http: {healthcheck: /}
    command: |
      set -eu
      mkdir -p "$PARCELA_DATA_DIR"
      if [ -f /task/saved ]; then
        cp /task/saved "$PARCELA_DATA_DIR/index.html"
      else
        cat page addition >"$PARCELA_DATA_DIR/index.html"
        cp "$PARCELA_DATA_DIR/index.html" /task/saved
      fi
      exec caddy file-server --root "$PARCELA_DATA_DIR" --listen 127.0.0.1:$PORT
YAML
    jj commit -m 'test: reviewed fixture'
    mv .jj ../metadata
    git rev-parse HEAD >../revision
    parcela create candidate --directory /task/candidate >/dev/null
    cd ..
    echo "$boot" >first-boot
    echo "$task" >candidate/page
    echo new >candidate/addition
else
    [[ $boot != "$(<first-boot)" ]]
    sha256sum -c checksums
    [[ $(<result) == "$task passed" ]]
fi
[[ $(git -C source rev-parse HEAD) == "$(<revision)" && $(<source/page) == reviewed ]]
[[ -z $(git -C source status --porcelain) ]]
cd candidate
[[ $(git rev-parse HEAD) == "$(<../revision)" && $(<page) == "$task" && $(<addition) == new ]]
[[ $(git status --porcelain) == $' M page\n?? addition' ]]
parcela up --no-share --name candidate --detach --backend-port 32500 >/dev/null
cert=$(parcela trust --print)
response=$(curl -fsS --max-time 4 --cacert "$cert" https://candidate-review.localhost:32443/)
[[ $response == "$task"$'\nnew' ]]
if [[ $task == expiry ]]; then
    printf '\nPREVIEW LIVE\n'
    while sleep 1; do
        curl -fsS --max-time 3 --cacert "$cert" https://candidate-review.localhost:32443/ >/dev/null
    done
    exit 1
fi
parcela down >/dev/null
parcela proxy stop >/dev/null
cd ..
if [[ $phase == edit ]]; then
    echo "$task passed" >result
    sha256sum candidate/page candidate/addition revision result saved first-boot >checksums
else
    echo "second editor" >>candidate/page
    [[ $(<source/page) == reviewed ]]
fi
printf '\nVERIFIED %s %s %s\n' "$task" "$phase" "$(<revision)"
GUEST
cd /
umount /task
printf '\nPASS %s\n' "$serial"
