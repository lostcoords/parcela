#!/bin/bash
# No network adapter, host files or shared Docker socket. The images,
# containers, daemon IDs, Unix sockets and volumes all live in guest RAM.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO"; tail -20 /run/compose.log 2>/dev/null || true' ERR
export PYTHON_COLORS=0 PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 DO_NOT_TRACK=1
mkdir -p /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
getent group docker >/dev/null || groupadd -r docker
useradd -m bob
if [[ -f /test-rootless ]]; then
    useradd -m alice
    # The cpio fixture does not carry the Arch package's capability xattrs.
    setcap cap_setuid=ep /usr/bin/newuidmap
    setcap cap_setgid=ep /usr/bin/newgidmap
    grep -q '^alice:' /etc/subuid || usermod --add-subuids 100000-165535 alice
    grep -q '^alice:' /etc/subgid || usermod --add-subgids 100000-165535 alice
    uid=$(id -u alice)
    runtime=/run/user/$uid
    if ! systemctl start dbus systemd-logind systemd-user-sessions "user@$uid.service"; then
        journalctl -b --no-pager -n 22 -u dbus -u systemd-logind -u "user-runtime-dir@$uid.service" -u "user@$uid.service"
        exit 1
    fi
    [[ -S "$runtime/bus" ]]
    export DOCKER_HOST="unix://$runtime/docker.sock"
    runner=(setpriv --reuid=alice --regid=alice --init-groups env -i
            HOME=/home/alice USER=alice PATH=/usr/bin XDG_RUNTIME_DIR="$runtime" DOCKER_HOST="$DOCKER_HOST"
            DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus")
else
    useradd -G docker -m alice
    runner=()
fi
start_engine() {
    local id=$1
    local engine=(dockerd --data-root "/var/lib/daemon-$id" --exec-root "/run/daemon-$id"
                  --pidfile /run/dockerd.pid --host unix:///run/docker.sock)
    if [[ -f /test-rootless ]]; then
        engine=("${runner[@]}" systemd-run --user --scope --unit="parcela-test-rootless-$id.scope"
                --property=Delegate=yes -- rootlesskit --net=none --copy-up=/etc --copy-up=/run
                --state-dir="$runtime/kit-$id" --propagation=rslave
                dockerd --rootless --data-root "/home/alice/engine-$id" --exec-root "$runtime/daemon-$id"
                --pidfile "$runtime/docker.pid" --host "$DOCKER_HOST")
    fi
    "${engine[@]}" \
        --storage-driver vfs --feature containerd-snapshotter=false \
        --bridge none --iptables=false --ip6tables=false --ip-forward=false --ip-masq=false \
        --userland-proxy=false >/run/compose.log 2>&1 &
    pid=$!
    for _ in {1..100}; do
        if "${runner[@]}" docker info --format '{{.ID}}' >/dev/null 2>&1; then return; fi
        kill -0 "$pid" || return 1
        sleep .1
    done
    return 1
}
stop_engine() {
    if [[ -f /test-rootless ]]; then
        kill "$(cat "$runtime/docker.pid")"
        wait "$pid"
        [[ ! -e "$runtime/docker.sock" ]]
    else
        kill "$pid"
        wait "$pid"
        [[ ! -e /run/docker.sock ]]
    fi
}
phase() {
    local name=machine::data::compose::tests::isolated_engine
    setpriv --reuid=alice --regid=alice --init-groups env -i \
        HOME=/home/alice USER=alice PATH=/usr/bin PARCELA_NO_TRUST=1 \
        DOCKER_CONTEXT=must-not-use DOCKER_HOST=unix:///run/must-not-use.sock \
        PARCELA_COMPOSE_PHASE="$1" /fixture --ignored --test-threads=1 --exact "$name" \
        --nocapture | tee /run/fixture-result
    grep -q 'test result: ok. 1 passed' /run/fixture-result
}
cd /
start_engine first
"${runner[@]}" docker compose version --short
# Import only guest package files, with no registry, host files or network.
tools=(/usr/bin/bash /usr/bin/cat /usr/bin/sleep)
mapfile -t libraries < <(ldd "${tools[@]}" | awk '/=> \// {print $3} $1 ~ /^\// && $1 !~ /:$/ {print $1}' | sort -u)
tar --dereference -cf - "${tools[@]}" "${libraries[@]}" | "${runner[@]}" docker import - parcela-fixture:offline
/opt/parcela/staging/parcela install --account alice --account bob --port 32443 >/run/install.json
echo
echo 'PASS offline Docker and Compose running in disposable KVM guest'
if [[ -f /test-rootless ]]; then
    [[ $(stat -c %u "/proc/$(cat "$runtime/docker.pid")") == "$(id -u alice)" ]]
    [[ ! -e /run/docker.sock && $(id -nG alice) != *docker* ]]
    "${runner[@]}" docker info --format '{{json .SecurityOptions}}' | grep -q 'name=rootless'
    if setpriv --reuid=bob --regid=bob --init-groups env HOME=/home/bob docker info >/dev/null 2>&1; then exit 1; fi
    [[ $("${runner[@]}" docker info --format '{{.CgroupDriver}}') == systemd ]]
    echo 'PASS unprivileged Docker daemon and no machine socket or second-account access'
fi
python -u /native-compose.py
if [[ -f /test-rootless ]]; then
    python -u /native-compose.py activate
    stop_engine
    start_engine replacement
    python -u /native-compose.py denied
    stop_engine
    start_engine first
    python -u /native-compose.py settle
    stop_engine
    echo PARCELA-COMPOSE-COMPLETE
    exit 0
fi
phase create
[[ -z $(docker ps -q) ]]
volume=parcela-00000000000000000000000000000002_items
path=$(docker volume inspect --format '{{.Mountpoint}}' "$volume")
[[ $path == "/var/lib/daemon-first/volumes/$volume/_data" && -d $path && ! -L $path ]]
printf 'retained-row\n' >"$path/fixture"
echo 'PASS distinct assignments, unowned volume denial and interrupted cleanup'
python -u /native-compose.py activate
stop_engine
start_engine replacement
phase switch
python -u /native-compose.py denied
echo 'PASS same socket with a new engine rejected'
stop_engine
start_engine first
python -u /native-compose.py settle
phase reopen
echo 'PASS foreign labels and cross-project container networks rejected'
[[ -z $(docker ps -q) ]]
[[ $(docker volume inspect --format '{{.Mountpoint}}' "$volume") == "$path" ]]
[[ $(cat "$path/fixture") == retained-row ]]
echo 'PASS original stopped containers and volume bytes retained after daemon restart'
stop_engine
echo PARCELA-COMPOSE-COMPLETE
