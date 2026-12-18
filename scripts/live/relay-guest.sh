#!/bin/bash
# Only scripts/check-relay-vm may run this as the VM's test service.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED line $LINENO: $BASH_COMMAND"' ERR
export PATH=/usr/local/bin:/usr/bin
export PARCELA_NO_TRUST=1 PARCELA_HTTPS_PORT=32443 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1

# bsdtar drops setuid bits when unpacking as an ordinary user on the host.
chmod 4755 /usr/bin/sudo
mkdir -p /var/tmp /var/lib /var/log
chmod 1777 /tmp /var/tmp
useradd -m tester
printf 'tester:disposable\n' | chpasswd
printf 'tester ALL=(ALL) ALL\nDefaults passwd_tries=1\n' >/etc/sudoers.d/parcela
chmod 440 /etc/sudoers.d/parcela
ip link set lo up
cd /home/tester
export HOME=$PWD USER=tester
as_user() { setpriv --reuid=tester --regid=tester --init-groups "$@"; }

# Give only the guest command a new PTY. Send the throwaway password after
# sudo asks for it, and invalidate cached credentials before each session.
mkfifo /run/answers
exec 3<>/run/answers
terminal() {
    local pid i
    as_user sudo -K
    : >/run/session
    as_user script -qefc "$2" /dev/null <&3 >/run/session 2>&1 &
    pid=$!
    for ((i=0; i<500; i++)); do
        if grep -q 'password for tester:' /run/session; then
            printf '%s\n' "$1" >&3
            break
        fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .02
    done
    if ! wait "$pid"; then cat /run/session; return 1; fi
    cat /run/session
}
approve() {
    terminal disposable "$1"
    grep -q 'password for tester:' /run/session
}
listening() { ss -H -ltn "sport = :$1" | grep -q .; }
occupy() {
    systemd-socket-activate -l "${2:-127.0.0.1}:$1" -a /usr/bin/cat &
    holder=$!
    for ((i=0; i<100; i++)); do
        if listening "$1"; then return; fi
        sleep .02
    done
    return 1
}
removed() {
    local name
    for name in parcela-https parcela-http; do
        [[ ! -e /etc/systemd/system/$name.socket && ! -e /etc/systemd/system/$name.service ]]
        [[ ! -L /etc/systemd/system/sockets.target.wants/$name.socket ]]
        if systemctl is-active --quiet "$name.socket" "$name.service"; then return 1; fi
    done
    if listening 443; then return 1; fi
}
untrusted() {
    if openssl verify "$cert" >/dev/null 2>&1; then return 1; fi
    [[ $(trust_files) == "$initial" ]]
}

trust_files() {
    find /etc/ca-certificates/trust-source /usr/share/ca-certificates/trust-source -type f -print | sort
}
initial=$(trust_files)
as_user bash -c 'mkdir public && echo smoke >public/index.html'
cat >parcela.yaml <<'YAML'
version: 1
project: smoke
services:
  web:
    http: {healthcheck: /}
    command: caddy file-server --root public --listen 127.0.0.1:$PORT
YAML
up='parcela up --detach --no-share --backend-port 32500'
terminal '' "$up"
cert=$(as_user parcela trust --print)
[[ -f $cert && ! -f $HOME/.local/state/parcela/proxy/trust-asked.crt ]]
if as_user parcela trust </dev/null; then exit 1; fi
untrusted
echo 'PASS first terminal up with PARCELA_NO_TRUST and noninteractive trust refusal'
if terminal wrong 'parcela trust'; then exit 1; fi
grep -q 'password for tester:' /run/session
untrusted
echo 'PASS refused sudo password leaves the CA untrusted'
approve 'parcela trust'
openssl verify "$cert"
openssl verify -no-CApath -CAfile /etc/ssl/cert.pem "$cert"
if as_user parcela trust --remove </dev/null; then exit 1; fi
comm -13 <(printf '%s\n' "$initial") <(trust_files) | sed 's/^/PASS Arch CA anchor added to /'
[[ $(curl -fsS https://smoke.localhost:32443/) == smoke ]]
echo 'PASS explicit CA trust in OpenSSL and curl'
as_user parcela down

occupy 443
if as_user parcela relay install </dev/null >/run/refusal 2>&1; then exit 1; fi
grep -q 'port 443 is already in use' /run/refusal
kill -0 "$holder"
kill "$holder"
wait "$holder" || true
removed
echo 'PASS occupied 443 preserved'

approve 'parcela relay install'
useradd -m peer
for action in install uninstall; do
    if setpriv --reuid=peer --regid=peer --init-groups env HOME=/home/peer \
            parcela relay "$action" </dev/null >/run/refusal 2>&1; then exit 1; fi
    grep -q 'does not identify peer as its owner' /run/refusal
    if as_user env PARCELA_HTTPS_PORT=32444 parcela --state-dir "$PWD/other" \
            relay "$action" </dev/null >/run/refusal 2>&1; then exit 1; fi
    grep -q 'installed relay targets :32443' /run/refusal
done
echo 'PASS other account and mismatched proxy denied relay changes before sudo'
as_user env -u PARCELA_NO_TRUST parcela up --detach --no-share --backend-port 32500 </dev/null >/run/start 2>&1
[[ $(curl -fsS https://smoke.localhost/) == smoke ]]
[[ $(curl -fsS -o /dev/null -w '%{redirect_url}' http://smoke.localhost/) == https://smoke.localhost/ ]]
for name in parcela-http parcela-https; do
    systemctl is-active --quiet "$name.socket"
    pid=$(systemctl show -p MainPID --value "$name.service")
    [[ $(ps -o user= -p "$pid") == tester ]]
done
echo 'PASS systemd socket activation, HTTPS and HTTP redirect under the invoking user'
as_user parcela down
approve 'parcela relay uninstall'
removed
if listening 80; then exit 1; fi
echo 'PASS relay uninstall closed both ports and removed units'

occupy 80
approve 'parcela relay install'
systemctl is-active --quiet parcela-https.socket
[[ ! -e /etc/systemd/system/parcela-http.socket ]]
approve 'parcela relay uninstall'
removed
kill -0 "$holder"
listening 80
kill "$holder"
echo 'PASS HTTPS-only uninstall left the unrelated port 80 listener running'

approve 'parcela trust --remove'
untrusted
as_user parcela proxy stop
echo 'PASS trust removal restored the original trust sources'
# With no VM NIC, an additional private address on lo models a LAN. Two
# independent Caddys terminate TLS on their own provisioned Unix sockets.
ip addr add 192.168.5.9/32 dev lo
cat >/etc/relay-map.json <<MAP
{"version":1,"interface":"lo","address":"192.168.5.9","accounts":[
 {"uid":$(id -u tester),"alias":"alice"},{"uid":$(id -u peer),"alias":"bob"}]}
MAP
occupy 443 192.168.5.9
if terminal disposable 'parcela relay install --shared-lan /etc/relay-map.json'; then exit 1; fi
kill -0 "$holder"
[[ ! -e /etc/systemd/system/parcela-lan.socket && ! -e /usr/local/libexec/parcela-lan && ! -e /run/parcela-lan ]]
if getent passwd parcela-lan; then exit 1; fi
kill "$holder"
wait "$holder" || :
echo 'PASS occupied LAN 443 preserved and partial installation removed'
approve 'parcela relay install --shared-lan /etc/relay-map.json'
as_user parcela --json relay status | grep -q '"active": true'
systemctl is-active --quiet parcela-lan.socket
start_lan() {
    local user=$1 alias=$2 dir=/home/$1 sock
    sock=/run/parcela-lan/$(id -u "$user")/ingress.sock
    openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -days 1 \
        -keyout "$dir/key.pem" -out "$dir/tls.pem" -subj "/CN=shop-$alias.local" \
        -addext "subjectAltName=DNS:shop-$alias.local"
    chown "$user" "$dir/key.pem"
    cat >"$dir/lan.json" <<CONFIG
{
  "admin":{"disabled":true},
  "apps":{
    "tls":{"certificates":{"load_files":[{"certificate":"$dir/tls.pem","key":"$dir/key.pem"}]}},
    "http":{"servers":{"lan":{
      "listen":["unix/$sock|0660"],
      "protocols":["h1","h2"],
      "automatic_https":{"disable":true},
      "tls_connection_policies":[{}],"strict_sni_host":true,
      "routes":[{"match":[{"host":["shop-$alias.local"]}],"handle":[{"handler":"static_response","body":"$alias"}]}]
    }}}
  }
}
CONFIG
    setpriv --reuid="$user" --regid="$user" --init-groups env HOME="$dir" \
        caddy run --config "$dir/lan.json" >/run/"$user".log 2>&1 &
    pids+=("$!")
    for ((i=0; i<100; i++)); do
        if [[ -S $sock ]]; then return; fi
        sleep .03
    done
    cat /run/"$user".log
    return 1
}
pids=()
start_lan tester alice
start_lan peer bob
lan_request() {
    local alias=$1 user=$2
    shift 2
    curl --max-time 5 --resolve "shop-$alias.local:443:192.168.5.9" --cacert "/home/$user/tls.pem" \
        "$@" "https://shop-$alias.local/"
}
if [[ $(lan_request alice tester -fsS) != alice ]]; then
    systemctl status parcela-lan.service --no-pager || :
    journalctl -u parcela-lan.service -b --no-pager | tail -10
    exit 1
fi
[[ $(lan_request bob peer -fsS) == bob ]]
[[ $(lan_request alice tester -sS -o /dev/null -w '%{http_code}' -H 'Host: shop-bob.local') == 421 ]]
if lan_request unknown tester -kfs; then exit 1; fi
pid=$(systemctl show -p MainPID --value parcela-lan.service)
[[ $(ps -o user:20= -p "$pid" | tr -d ' ') == parcela-lan ]]
echo 'PASS two accounts, isolated TLS termination, SNI dispatch and authority refusal'
systemctl disable --now parcela-lan.socket
as_user parcela --json relay status | grep -q '"active": false'
if lan_request alice tester -fs; then exit 1; fi
systemctl enable --now parcela-lan.socket
[[ $(lan_request alice tester -fsS) == alice ]]
echo 'PASS disabled relay denied new requests, reactivation preserved account sockets'
kill "${pids[@]}"
wait "${pids[@]}" || :
approve 'parcela relay uninstall --shared-lan'
[[ ! -e /etc/systemd/system/parcela-lan.socket && ! -e /usr/local/libexec/parcela-lan ]]
if listening 443; then exit 1; fi
echo 'PASS shared LAN relay removed'
if [[ -f /lan-check ]]; then
    # shellcheck source=scripts/live/lan-guest.sh
    source /lan-check
fi
echo PARCELA-VM-COMPLETE
