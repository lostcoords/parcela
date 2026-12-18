#!/bin/bash
# Sourced only by the offline Linux relay test. No host network or mounts.
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
insmod /veth.ko
ip netns add client
ip link add fixture type veth peer name phone netns client
ip addr add 192.168.5.10/24 dev fixture
ip link set fixture multicast on up
ip -n client link set lo up
ip -n client addr add 192.168.5.11/24 dev phone
ip -n client link set phone multicast on up
systemctl start dbus.socket
mkdir -p /run/avahi-daemon
avahi-daemon --daemonize --no-chroot --no-drop-root --no-rlimits
cat >/etc/relay-map.json <<MAP
{"version":1,"interface":"fixture","address":"192.168.5.10","accounts":[
 {"uid":$(id -u tester),"alias":"alice"},{"uid":$(id -u peer),"alias":"bob"}]}
MAP
approve 'parcela relay install --shared-lan /etc/relay-map.json'

# Two independent Parcela processes with identical project labels.
account() (
    local user=$1 port=32443
    shift
    if [[ $user == peer ]]; then port=32444; fi
    cd "/home/$user" || exit
    setpriv --reuid="$user" --regid="$user" --init-groups env HOME="$PWD" USER="$user" \
        PARCELA_HTTPS_PORT="$port" parcela "$@"
)
start_share() {
    local user=$1 alias=$2 port=$3 dir=/home/$1
    mkdir -p "$dir/public"
    printf '%s\n' "$alias" >"$dir/public/index.html"
    chown -R "$user" "$dir/public"
    if [[ $user == peer ]]; then cp /home/tester/parcela.yaml "$dir/"; fi
    account "$user" config set sharing.lan_alias "$alias"
    account "$user" config set sharing.lan_relay true
    account "$user" up --detach --lan-ip 192.168.5.10 --backend-port "$port"
    account "$user" trust --print >"/run/$alias.ca"
    for ((i=0; i<80; i++)); do
        if account "$user" --json status --current | grep '"lan_published": true' >/dev/null; then
            avahi-resolve -4 -n "smoke-$alias.local" | grep '192.168.5.10'
            return
        fi
        sleep .1
    done
    account "$user" --json status --current | grep -E 'lan|shared|unavailable'
    tail -20 "$dir/.local/state/parcela/proxy/proxy.log" || :
    return 1
}
visit() {
    local alias=$1
    shift
    ip netns exec client curl --max-time 4 -sS --resolve "smoke-$alias.local:443:192.168.5.10" \
        --cacert "$(cat "/run/$alias.ca")" "$@" "https://smoke-$alias.local/"
}
pair() {
    local user=$1 alias=$2 id
    [[ $(visit "$alias" -H 'Sec-Fetch-Dest: document' -c "/run/$alias.cookies" -o /dev/null -w '%{http_code}') == 403 ]]
    id=$(account "$user" --json devices | sed -n 's/^ *"id": "\([^"]*\)".*/\1/p')
    [[ -n $id ]]
    account "$user" devices approve "$id"
    [[ $(visit "$alias" -b "/run/$alias.cookies" -f) == "$alias" ]]
}
start_share tester alice 32500
start_share peer bob 32501
pair tester alice
# Deliberately replay Alice's device cookie under Bob's host.
cookie=$(awk 'NF == 7 { print $6 "=" $7 }' /run/alice.cookies)
[[ -n $cookie ]]
[[ $(visit bob -H "Cookie: $cookie" -H "Sec-Fetch-Dest: image" -o /dev/null -w '%{http_code}') == 403 ]]
pair peer bob
if ss -H -ltn | grep -Eq '192.168.5.10:(32443|32444)\b'; then exit 1; fi
echo 'PASS integrated Parcela LAN names, Avahi, per-account TLS and browser approvals'
# Kill only Alice's Caddy. SIGKILL leaves a Unix socket inode behind. The
# server must recognize its own stale listener before accepting another one.
account_caddy() {
    account "$1" --json server status | sed -n 's/^ *"caddy_pid": \([0-9]*\).*/\1/p'
}
old=$(account_caddy tester)
bob=$(account_caddy peer)
sock="/run/parcela-lan/$(id -u tester)/ingress.sock"
[[ $old =~ ^[1-9][0-9]+$ && $bob =~ ^[1-9][0-9]+$ && $old != "$bob" && -S $sock ]]
as_user kill -KILL "$old"
[[ -S $sock ]]
[[ $(visit bob -b /run/bob.cookies -f) == bob ]]
for ((i=0; i<100; i++)); do
    if [[ $(visit alice -b /run/alice.cookies -f 2>/dev/null) == alice ]]; then break; fi
    sleep .2
done
if ((i == 100)); then
    account tester --json status --current | grep -E 'lan|shared|unavailable' || :
    tail -15 /home/tester/.local/state/parcela/proxy/proxy.log || :
    exit 1
fi
new=$(account_caddy tester)
[[ $new =~ ^[1-9][0-9]+$ && $new != "$old" && $(account_caddy peer) == "$bob" ]]
echo 'PASS shared LAN listener and approval recover after one account Caddy is killed'
# Allow mDNS cache expiration after the goodbye packet. A stale DNS
# answer must never be sufficient to reach a stopped app.
withdrawn() {
    local alias=$1 host="smoke-$1.local" result i
    # A 403 from the approval middleware would still mean a live route.
    result=$(visit "$alias" -H 'Sec-Fetch-Dest: document' -o /dev/null -w '%{http_code}' 2>/dev/null) || :
    [[ $result == 000 ]]
    for ((i=0; i<25; i++)); do
        # avahi-resolve also exits zero after an unanswered query.
        result=$(LC_ALL=C timeout -k 1 8 avahi-resolve -4 -n "$host" 2>&1) || :
        if [[ $result == *"Timeout reached"* ]]; then
            avahi-daemon --check
            return
        fi
        if [[ $result != *"192.168.5.10"* ]]; then
            echo "Unexpected Avahi response for $host: $result" >&2
            return 1
        fi
        sleep .2
    done
    echo "Avahi retained $host" >&2
    return 1
}
account tester devices revoke --all
[[ $(visit alice -b /run/alice.cookies -H "Sec-Fetch-Dest: image" -o /dev/null -w '%{http_code}') == 403 ]]
account tester down
withdrawn alice
[[ $(visit bob -b /run/bob.cookies -f) == bob ]]
account peer down
withdrawn bob
account peer server stop
account tester server stop
approve 'parcela relay uninstall --shared-lan'
echo 'PASS removal withdraws Avahi names without affecting the other account'
