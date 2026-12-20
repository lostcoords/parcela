#!/bin/bash -p
# Disposable Apple Virtualization.framework guest ONLY. Discard the VM after
# the test. Use scripts/package-native --macos-guest on the builder.
# The guest image supplies ordinary local accounts parcelaalice and
# parcelabob. Stage this file, two distinct verified native builds named
# parcela and parcela-next, and the compiled native-macos-app.rs fixture under
# /opt/parcela/staging (root:wheel, 0755). For this guest boot only, place
# kern.bootsessionuuid on a line in /private/var/db/parcela-guest-approval
# (root:wheel, 0600). Run this script by its absolute path as root with
# --disposable-macos-guest. No Keychain operation, Caddy or external network.
set -Eeuo pipefail
export PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root LC_ALL=C
export PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 PARCELA_CONFIG=/dev/null DO_NOT_TRACK=1
unset CDPATH ENV BASH_ENV SUDO_ASKPASS TMPDIR
umask 077

refuse() { printf 'Refusing guest test: %s\n' "$*" >&2; exit 2; }
no_acl() {
    local description
    description=$(ls -lde "$1") || return 1
    [[ $description != *$'\n'* ]]
}
stage=/opt/parcela/staging
marker=/private/var/db/parcela-guest-approval
[[ $# == 1 && $1 == --disposable-macos-guest && $0 == "$stage/native-macos-guest.sh" ]] || refuse 'missing guest invocation'
[[ $UID == 0 && $EUID == 0 && $(uname -s) == Darwin ]] || refuse 'requires the guest administrator'
[[ $(sysctl -n hw.model) =~ ^VirtualMac[0-9]+,[0-9]+$ && $(sysctl -n kern.hv_vmm_present) == 1 ]] || refuse 'not an Apple virtual machine'
for dir in / /opt /opt/parcela "$stage" /private /private/var /private/var/db; do
    [[ ! -L $dir && -d $dir && $(stat -f '%u:%Lp' "$dir") == 0:755 ]] || refuse "unprotected $dir"
    no_acl "$dir" || refuse "extra permissions on $dir"
done
for file in "$marker" "$0" "$stage/parcela" "$stage/parcela-next" "$stage/native-macos-app"; do
    expected=755
    if [[ $file == "$marker" ]]; then expected=600; fi
    [[ ! -L $file && -f $file && $(stat -f '%u:%g:%Lp:%l' "$file") == "0:0:$expected:1" ]] || refuse "unprotected $file"
    no_acl "$file" || refuse "extra permissions on $file"
done
boot=$(sysctl -n kern.bootsessionuuid)
[[ ${#boot} == 36 && $(cat "$marker") == "$boot" ]] || refuse 'guest boot is not approved'
if cmp -s "$stage/parcela" "$stage/parcela-next"; then refuse 'two distinct builds required'; fi
alice=parcelaalice
bob=parcelabob
for user in "$alice" "$bob"; do
    [[ $(id -u "$user") -ge 501 && " $(id -G "$user") " != *" 80 "* ]] || refuse 'ordinary test logins required'
done
[[ $(id -u "$alice") != "$(id -u "$bob")" ]] || refuse 'distinct test users required'
for identity in _parcela_edge _parcela_issuer; do
    if id "$identity" >/dev/null 2>&1; then refuse "existing service identity $identity"; fi
done
state=/private/var/db/parcela
config='/Library/Application Support/Parcela'
exe=/opt/parcela/bin/parcela
cli=/usr/local/bin/parcela
edge=org.parcela.edge
issuer=org.parcela.issuer
incumbent=org.parcela.guest.occupied
for entry in "$state" "$config" "$exe" /usr/local/bin/parcela; do
    [[ ! -e $entry && ! -L $entry ]] || refuse "existing installation at $entry"
done
for daemon in "$edge" "$issuer" "$incumbent" org.parcela.https org.parcela.lan; do
    if launchctl print "system/$daemon" >/dev/null 2>&1; then refuse "existing job $daemon"; fi
done

cd /
results=$(mktemp -d /private/var/db/parcela-guest-results.XXXXXX)
printf 'Test reports in %s\n' "$results"
trap 'printf "FAILED guest test at line %s\n" "$LINENO" >&2' ERR
field() { plutil -extract "$2" raw -o - "$1"; }
reject() {
    local reason=$1
    shift
    if "$@" >"$results/refusal" 2>&1; then echo 'unexpected success' >&2; return 1; fi
    if [[ -n $reason ]]; then grep -Fq "$reason" "$results/refusal"; fi
}
as_user() {
    local user=$1
    shift
    /usr/bin/sudo -n -H -u "$user" -- /usr/bin/env -i PATH="$PATH" USER="$user" LOGNAME="$user" HOME="/Users/$user" \
        PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 PARCELA_CONFIG=/dev/null DO_NOT_TRACK=1 "$@"
}
job_pid() {
    launchctl print "system/$1" | awk '$1=="pid" && $2=="=" {pid=$3} END {if (pid <= 1) exit 1; print pid}'
}
owner() { ps -o uid= -p "$1" | awk '{print $1}'; }
install_args=(install --account "$alice=alice" --account "$bob=bob" --port 38436 --streams 32 --max-runs 1 --backend-first 38300 --backend-last 38331)
first=$stage/parcela
second=$stage/parcela-next
reject 'administrator' as_user "$alice" "$first" "${install_args[@]}" --plan
"$first" "${install_args[@]}" --plan >"$results/plan"
[[ $(field "$results/plan" changed) == true && ! -e $state && ! -e $config && ! -e $exe ]]

# A loaded socket job without a running process must keep its listener.
cat >"$results/$incumbent.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>$incumbent</string>
<key>UserName</key><string>nobody</string>
<key>ProgramArguments</key><array><string>/usr/bin/false</string></array>
<key>Sockets</key><dict><key>Occupied</key><dict>
<key>SockNodeName</key><string>127.0.0.1</string>
<key>SockFamily</key><string>IPv4</string>
<key>SockProtocol</key><string>TCP</string>
<key>SockServiceName</key><integer>38436</integer>
</dict></dict>
</dict></plist>
PLIST
chmod 644 "$results/$incumbent.plist"
launchctl bootstrap system "$results/$incumbent.plist"
trap 'launchctl bootout "system/$incumbent"' EXIT
reject 'occupied' "$first" "${install_args[@]}" --plan
reject 'occupied' "$first" "${install_args[@]}"
[[ ! -e $state && ! -e $config && ! -e $exe ]]
launchctl print "system/$incumbent" >/dev/null
launchctl bootout "system/$incumbent"
trap - EXIT
echo 'PASS preflight, unprivileged refusal and idle launchd conflict'

"$first" "${install_args[@]}" >"$results/install"
[[ $(field "$results/install" changed) == true ]]
# Test the public CA contract without adding anything to the Keychain.
root=$(field "$results/install" trust.fingerprint)
for user in "$alice" "$bob"; do
    [[ $(as_user "$user" "$cli" trust --print) == "$config/root.crt" ]]
    as_user "$user" "$cli" trust --export >"$results/$user.crt"
    cmp "$config/root.crt" "$results/$user.crt"
    reject 'PARCELA_NO_TRUST' as_user "$user" "$cli" trust
    reject 'PARCELA_NO_TRUST' as_user "$user" "$cli" trust --remove "$root"
done
echo 'PASS both users export the installed CA and refuse guarded trust changes'
a_id=$(field "$config/machine.yaml" accounts.0.id)
b_id=$(field "$config/machine.yaml" accounts.1.id)
[[ $a_id != "$b_id" && ${#a_id} == 36 && ${#b_id} == 36 ]]
edge_pid=$(job_pid "$edge")
issuer_pid=$(job_pid "$issuer")
[[ $edge_pid != "$issuer_pid" && $(owner "$edge_pid") == "$(id -u _parcela_edge)" ]]
[[ $(owner "$issuer_pid") == "$(id -u _parcela_issuer)" ]]
[[ $(id -u _parcela_issuer) != "$(id -u _parcela_edge)" ]]
for role in _parcela_edge _parcela_issuer; do
    [[ $(as_user "$role" /usr/bin/id -u) == "$(id -u "$role")" ]]
    [[ $(id -u "$role") == "$(id -g "$role")" ]]
    dscl . -read "/Users/$role" UserShell | grep -Fq /usr/bin/false
    dscl . -read "/Users/$role" NFSHomeDirectory | grep -Fq /var/empty
done
[[ $(readlink "$cli") == "$exe" ]]
"$cli" "${install_args[@]}" >"$results/reconcile"
[[ $(field "$results/reconcile" changed) == false ]]
[[ $(job_pid "$edge") == "$edge_pid" && $(job_pid "$issuer") == "$issuer_pid" ]]
as_user "$alice" /bin/test -r "$state/accounts/$a_id/proof"
as_user "$bob" /bin/test -r "$state/accounts/$b_id/proof"
reject '' as_user "$alice" /bin/test -w "$state/accounts/$a_id/proof"
reject '' as_user "$bob" /bin/test -r "$state/accounts/$a_id/proof"
reject '' as_user "$bob" /bin/test -x "$state/accounts/$a_id/state"
reject '' as_user "$bob" /bin/test -x "$state/run/${a_id//-/}/ipc"
reject '' as_user _parcela_edge /bin/test -r "$state/signer/issuer.pem"
as_user _parcela_issuer /bin/test -r "$state/signer/issuer.pem"
for user in "$alice" "$bob" _parcela_edge _parcela_issuer; do
    reject '' as_user "$user" /bin/test -r "$state/maintenance/root.pem"
done
# Even matching POSIX ownership of a child cannot bypass the parent ACL.
probe=$state/accounts/$a_id/reuse-probe
touch "$probe"
chown "$bob" "$probe"
chmod 400 "$probe"
reject '' as_user "$bob" /bin/test -r "$probe"
rm "$probe"
echo 'PASS two non-login roles, ACL boundaries, key separation and stable reconciliation'

# Keep both accounts disabled for login. A changed shell on the *other*
# service identity must still stop a new issuer before it opens the key.
ready=$state/run/issuer/sign.ready
launchctl bootout "system/$issuer"
if [[ -S $ready && ! -L $ready ]]; then as_user _parcela_issuer /bin/rm "$ready"; fi
[[ ! -e $ready && ! -L $ready ]]
drift=/usr/bin/parcela-no-such-shell
[[ ! -e $drift && ! -L $drift ]]
restore_role() { dscl . -change /Users/_parcela_edge UserShell "$drift" /usr/bin/false; }
dscl . -change /Users/_parcela_edge UserShell /usr/bin/false "$drift"
trap restore_role EXIT
reject 'service identity _parcela_edge has changed' "$first" install --plan
launchctl bootstrap system "/Library/LaunchDaemons/$issuer.plist"
startup_refused() {
    launchctl print "system/$issuer" | awk '$1=="last" && $2=="exit" && $3=="code" && $5+0>0 {failed=1} END {exit !failed}'
}
for _ in {1..60}; do
    if startup_refused; then break; fi
    sleep 0.25
done
startup_refused
[[ ! -e $ready && ! -L $ready ]]
restore_role
trap - EXIT
launchctl kickstart -k "system/$issuer"
for _ in {1..60}; do
    if [[ -S $ready ]]; then break; fi
    sleep 0.25
done
[[ -S $ready ]]
"$first" install >"$results/role-recovered"
[[ $(field "$results/role-recovered" changed) == false ]]
echo 'PASS service startup refused changed role settings with unchanged UID and UUID'

# Occupy only the private claim pathname. The edge receives both TCP
# descriptors, fails before acknowledging them and is restarted by launchd.
# The old build must come back without committing any requested changes.
run=$state/run/edge
claim=$run/control.claim
receipt=$state/installation.json
saved=/opt/parcela/bin/.rollback/parcela
original=$(stat -f '%d:%i' "$exe")
cp "$config/machine.yaml" "$results/before"
cp "/Library/LaunchDaemons/$edge.plist" "$results/edge-before"
if [[ -S $claim && ! -L $claim ]]; then as_user _parcela_edge /bin/rm "$claim"; fi
[[ ! -e $claim && ! -L $claim ]]
as_user _parcela_edge /usr/bin/touch "$claim"
reject 'listener handover rolled back' "$second" install --port 38437 --disable "$alice" &
attempt=$!
observed=false
for _ in {1..250}; do
    if [[ -f $state/switching && -f $saved && $(stat -f '%d:%i' "$saved") == "$original" ]]; then
        cmp "$second" "$exe"
        if as_user "$alice" /bin/test -r "$saved"; then exit 1; fi
        observed=true
        break
    fi
    sleep 0.10
done
wait "$attempt"
[[ $observed == true && ! -e $saved && $(stat -f '%d:%i' "$exe") == "$original" ]]
as_user _parcela_edge /bin/rm "$claim"
[[ ! -e $state/switching && ! -e $state/prepare-fence.json && $(job_pid "$edge") != "$edge_pid" ]]
cmp "$config/machine.yaml" "$results/before"
cmp "/Library/LaunchDaemons/$edge.plist" "$results/edge-before"
cmp "$exe" "$first"
as_user "$alice" /bin/test -r "$state/accounts/$a_id/proof"
"$first" install >"$results/recovered"
[[ $(field "$results/recovered" changed) == false ]]

# Interrupt a port-only claim after bootstrap. A new edge waiting on
# control.claim, the previous control.ready and an unchanged executable
# must not trick recovery into querying the old, unserved control socket.
if [[ -S $claim && ! -L $claim ]]; then as_user _parcela_edge /bin/rm "$claim"; fi
[[ ! -e $claim && ! -L $claim && -S $run/control.ready ]]
as_user _parcela_edge /usr/bin/touch "$claim"
"$first" install --port 38437 >"$results/interrupted" 2>&1 &
attempt=$!
for _ in {1..100}; do
    if [[ -f $state/switching ]] && grep -q '38437' "/Library/LaunchDaemons/$edge.plist" &&
        launchctl print "system/$edge" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done
[[ -f $state/switching && -e $state/prepare-fence.json ]]
grep -q '38437' "/Library/LaunchDaemons/$edge.plist"
launchctl print "system/$edge" >/dev/null
kill -KILL "$attempt"
wait "$attempt" 2>/dev/null || [[ $? == 137 ]]
as_user _parcela_edge /bin/rm "$claim"
launchctl kickstart -k "system/$edge"
for _ in {1..200}; do
    if [[ -S $claim ]]; then break; fi
    sleep 0.1
done
[[ -S $claim && -S $run/control.sock && -S $run/control.ready ]]
[[ $(field "$receipt" pending.stage) == claiming ]]
[[ $(owner "$(job_pid "$edge")") == "$(id -u _parcela_edge)" ]]
"$first" install --port 38437 --plan >"$results/pending-port"
[[ $(field "$results/pending-port" pending_stage) == claiming ]]
"$first" install >"$results/resume-port"
[[ $(field "$results/resume-port" changed) == false ]]
[[ ! -e $state/switching && ! -e $state/prepare-fence.json ]]
cmp "$config/machine.yaml" "$results/before"
cmp "/Library/LaunchDaemons/$edge.plist" "$results/edge-before"
echo 'PASS rollback with the same executable and an edge still waiting for policy'

# The running process already owns this lock. Block both the attempted
# replacement and the restoration, then boot out the failed job. This leaves
# the precise on-disk state of interruption between restoring its plist and
# bootstrapping it. Replanning must first start and authenticate the old edge.
lock=$run/control.lock
[[ ! -L $lock && -f $lock && $(stat -f '%u:%Lp:%l' "$lock") == "$(id -u _parcela_edge):600:1" ]]
as_user _parcela_edge /bin/chmod 000 "$lock"
reject 'rollback not verified' "$second" install --port 38437
[[ $(field "$receipt" pending.stage) == claiming && ! -e $state/switching && -e $state/prepare-fence.json ]]
[[ ! -e $saved && $(stat -f '%d:%i' "$exe") == "$original" ]]
cmp "/Library/LaunchDaemons/$edge.plist" "$results/edge-before"
launchctl bootout "system/$edge"
as_user _parcela_edge /bin/chmod 600 "$lock"
"$first" install >"$results/restarted"
[[ $(field "$results/restarted" changed) == false && ! -e $state/prepare-fence.json ]]
[[ $(owner "$(job_pid "$edge")") == "$(id -u _parcela_edge)" ]]
cmp "$config/machine.yaml" "$results/before"
as_user "$alice" "$stage/native-macos-app" --probe-loopback 38437
echo 'PASS failed launchd claim, prior policy retention and interrupted rollback recovery'

project() {
    local user=$1 dir
    dir=$(as_user "$user" /usr/bin/mktemp -d /private/tmp/parcela-project.XXXXXX)
    as_user "$user" /usr/bin/tee "$dir/parcela.yaml" >/dev/null <<'MANIFEST' || return 1
version: 1
project: sample
readiness_timeout_seconds: 10
hooks:
  setup:
    command: '/usr/bin/id -u >> setup-count'
services:
  web:
    command: exec /opt/parcela/staging/native-macos-app
    http: {healthcheck: /}
MANIFEST
    printf '%s\n' "$dir"
}
fetch() {
    local url=$1 addr=$2 host
    host=${url#https://}
    host=${host%%:*}
    [[ $host == *.localhost && $url == "https://$host:38436"* ]] || return 1
    /usr/bin/curl -q --noproxy '*' --proto '=https' --cacert "$config/root.crt" --resolve "$host:38436:$addr" \
        --connect-timeout 2 --max-time 4 --fail --silent "$url"
}
verify_run() {
    local user=$1 info=$2 uid url body
    uid=$(id -u "$user")
    url=$(field "$info" endpoints.0.url)
    [[ $(owner "$(field "$info" owner_pid)") == "$uid" && $(owner "$(field "$info" agent_pid)") == "$uid" ]] || return 1
    body=$(fetch "$url" 127.0.0.1) || return 1
    [[ $body == "uid=$uid pid="* && $(fetch "$url" '[::1]') == "$body" ]] || return 1
    [[ ${body##*pid=} =~ ^[1-9][0-9]*$ && $(owner "${body##*pid=}") == "$uid" ]] || return 1
    echo "$body"
}
a_dir=$(project "$alice")
b_dir=$(project "$bob")
# Only one backend port is available across both identities. The losing
# enrollment cannot run even its setup hook until the winner releases it.
"$first" install --backend-first 38300 --backend-last 38300 >"$results/one-port"
start_contender() {
    as_user "$1" "$cli" --json -C "$2" up >"$results/race-$1" 2>"$results/race-$1.err"
}
check_contender() {
    local user=$1 dir=$2 info=$results/race-$1
    [[ $(field "$info" endpoints.0.backend_port) == 38300 ]]
    [[ $(as_user "$user" /bin/cat "$dir/setup-count") == "$(id -u "$user")" ]]
    verify_run "$user" "$info" >/dev/null
    as_user "$user" "$cli" --json -w "$(field "$info" workspace)" down --if-run "$(field "$info" run)" >/dev/null
}
start_contender "$alice" "$a_dir" &
a_start=$!
start_contender "$bob" "$b_dir" &
b_start=$!
a_exit=0
b_exit=0
wait "$a_start" || a_exit=$?
wait "$b_start" || b_exit=$?
if (( a_exit == 0 && b_exit != 0 )); then
    winner=$alice winner_dir=$a_dir loser=$bob loser_dir=$b_dir
elif (( a_exit != 0 && b_exit == 0 )); then
    winner=$bob winner_dir=$b_dir loser=$alice loser_dir=$a_dir
else
    echo 'expected exactly one successful contender' >&2
    exit 1
fi
[[ $(field "$results/race-$loser.err" error) == no_free_backend_ports ]]
[[ ! -e $loser_dir/setup-count && ! -L $loser_dir/setup-count ]]
check_contender "$winner" "$winner_dir"
cp "$results/race-$loser.err" "$results/denied-before-setup"
start_contender "$loser" "$loser_dir"
check_contender "$loser" "$loser_dir"
"$first" install --backend-last 38331 >"$results/restore-ports"
echo 'PASS one port, one setup, one owner and immediate reuse by the losing account'

as_user "$alice" "$cli" --json -C "$a_dir" up >"$results/alice" &
a_start=$!
as_user "$bob" "$cli" --json -C "$b_dir" up >"$results/bob" &
b_start=$!
wait "$a_start"
wait "$b_start"
a_ws=$(field "$results/alice" workspace)
b_ws=$(field "$results/bob" workspace)
a_run=$(field "$results/alice" run)
b_run=$(field "$results/bob" run)
[[ $a_ws != "$b_ws" && $a_run != "$b_run" && $(field "$results/alice" endpoints.0.url) != "$(field "$results/bob" endpoints.0.url)" ]]
a_app=$(verify_run "$alice" "$results/alice")
b_app=$(verify_run "$bob" "$results/bob")
reject 'unknown_workspace' as_user "$alice" "$cli" --json -w "$b_ws" status
reject 'quota' as_user "$alice" "$cli" --json -C "$(project "$alice")" up
approval="$state/approvals/$a_id/names"
as_user "$alice" /bin/test -w "$approval"
as_user _parcela_issuer /bin/test -r "$approval"
for binding in "$approval"/*; do
    [[ ! -L $binding && -f $binding && ${binding##*/} =~ ^[0-9a-f-]{36}$ ]]
    [[ $(stat -f '%u:%g:%Lp:%l' "$binding") == "$(id -u "$alice"):$(id -g _parcela_issuer):640:1" ]]
    no_acl "$binding"
    as_user _parcela_issuer /bin/test -r "$binding"
    reject '' as_user _parcela_issuer /bin/test -w "$binding"
    reject '' as_user _parcela_edge /bin/test -r "$binding"
    reject '' as_user "$bob" /bin/test -r "$binding"
done
reject '' as_user _parcela_edge /bin/test -x "$approval"
reject '' as_user "$bob" /bin/test -x "$approval"
for flag in --plan ''; do
    reject 'stop all affected runs' "$first" uninstall ${flag:+"$flag"}
    reject 'stop all affected runs' "$second" install ${flag:+"$flag"}
    reject 'stop all affected runs' "$first" install --disable "$alice" ${flag:+"$flag"}
    reject 'stop all affected runs' "$first" install --port 38437 ${flag:+"$flag"}
done
echo 'PASS two real users, isolated origins, HTTPS on both families, quotas and busy-operation refusals'

for label in "$edge" "$issuer"; do
    pid=$(job_pid "$label")
    launchctl kickstart -k "system/$label"
    for _ in {1..60}; do
        if new_pid=$(job_pid "$label") && [[ $new_pid != "$pid" ]] &&
            [[ $(fetch "$(field "$results/alice" endpoints.0.url)" 127.0.0.1) == "$a_app" ]] &&
            [[ $(fetch "$(field "$results/bob" endpoints.0.url)" '[::1]') == "$b_app" ]]; then break; fi
        sleep 0.25
    done
    [[ $(job_pid "$label") != "$pid" ]]
    [[ $(verify_run "$alice" "$results/alice") == "$a_app" && $(verify_run "$bob" "$results/bob") == "$b_app" ]]
done
as_user "$alice" "$cli" --json -w "$a_ws" status --wait >"$results/resumed"
[[ $(field "$results/resumed" run) == "$a_run" ]]
as_user "$alice" "$cli" --json -w "$a_ws" down --if-run "$a_run" >/dev/null
"$first" install --disable "$alice" >"$results/disabled"
[[ ! -e $state/accounts/$a_id && -d $state/retired/$a_id/state ]]
reject '' as_user "$alice" /bin/test -x "$state/retired/$a_id/state"
reject '' "$first" install --account "$alice"
"$first" install --reenroll "$alice=alice" >"$results/replaced"
[[ $(field "$config/machine.yaml" accounts.1.login) == "$alice" && $(field "$config/machine.yaml" accounts.1.id) != "$a_id" ]]
[[ $(verify_run "$bob" "$results/bob") == "$b_app" ]]
as_user "$bob" "$cli" --json -w "$b_ws" down --if-run "$b_run" >/dev/null
echo 'PASS daemon recovery, retained app PIDs and account-specific withdrawal'

"$second" install >"$results/upgrade"
cmp "$exe" "$second"
[[ ! -e $saved && $(stat -f '%d:%i' "$exe") != "$original" ]]
[[ $(field "$results/upgrade" changed) == true && $(field "$results/upgrade" trust.fingerprint) == "$root" ]]
"$second" install --rotate-intermediate >"$results/rotation"
[[ $(field "$results/rotation" trust.fingerprint) == "$root" ]]
as_user "$bob" "$cli" trust --export | cmp "$results/$bob.crt" -
"$second" install --port 38437 >"$results/port"
[[ $(field "$config/machine.yaml" local.port) == 38437 ]]
as_user "$alice" "$stage/native-macos-app" --probe-loopback 38436
"$second" uninstall >"$results/removed"
[[ ! -e $exe && ! -L /usr/local/bin/parcela && ! -e $config/machine.yaml && -f $config/anchors/$root.crt ]]
cmp "$results/$alice.crt" "$config/anchors/$root.crt"
for label in "$edge" "$issuer"; do
    if launchctl print "system/$label" >/dev/null 2>&1; then exit 1; fi
done
as_user "$alice" "$stage/native-macos-app" --probe-loopback 38437
"$second" uninstall >"$results/noop"
[[ $(field "$results/noop" changed) == false ]]
"$second" "${install_args[@]}" >"$results/reinstalled"
[[ $(field "$results/reinstalled" trust.fingerprint) != "$root" ]]
as_user "$alice" "$cli" trust --export >"$results/new-root.crt"
cmp "$config/root.crt" "$results/new-root.crt"
cmp "$results/$alice.crt" "$config/anchors/$root.crt"
"$second" uninstall >"$results/final"
cmp "$results/new-root.crt" "$config/anchors/$(field "$results/reinstalled" trust.fingerprint).crt"
cmp "$results/$alice.crt" "$config/anchors/$root.crt"
as_user "$alice" "$stage/native-macos-app" --probe-loopback 38436
as_user "$alice" /bin/test -f "$a_dir/parcela.yaml"
as_user "$bob" /bin/test -f "$b_dir/parcela.yaml"
echo 'PASS upgrade, rotation, port handover, uninstall, fresh issuer and source retention'
