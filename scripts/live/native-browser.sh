#!/bin/bash
# Systemd runs this file as /check in a disposable no-NIC guest only.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
trap 'echo "FAILED in browser guest line $LINENO"; exit 1' ERR
export PATH=/usr/local/bin:/usr/bin HOME=/root
export PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 PARCELA_CONFIG=/dev/null DO_NOT_TRACK=1
mkdir -p /var/tmp /var/log /var/lib /usr/local/bin
chmod 1777 /tmp /var/tmp
ip link set lo up
[[ $(ls /sys/class/net) == lo ]]
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
for login in alice bob; do
    useradd -m "$login"
    install -d -m700 -o "$login" -g "$login" "/home/$login/sample"
done
cat >/home/alice/sample/parcela.yaml <<'YAML'
version: 1
project: sample
readiness_timeout_seconds: 10
services:
  web:
    command: exec /usr/bin/node /suite/app-installed.mjs
    http: {healthcheck: /}
  rails:
    command: exec /usr/bin/ruby /suite/app.rb
    env: {GEM_HOME: /suite/rails-bundle}
    http: {subdomain: rails, healthcheck: /health}
YAML
chown alice:alice /home/alice/sample/parcela.yaml
cat >/home/bob/sample/parcela.yaml <<'YAML'
version: 1
project: sample
readiness_timeout_seconds: 10
ports: [cache]
services:
  web:
    command: exec /usr/bin/python -u /suite/native-app.py
    http: {healthcheck: /}
YAML
chown bob:bob /home/bob/sample/parcela.yaml
as_user() {
    local login=$1
    shift
    setpriv --reuid="$login" --regid="$login" --init-groups env HOME="/home/$login" USER="$login" "$@"
}
# The guest has no NIC. Compile the pinned gems as Alice, outside the checkout.
(
    install -d -m700 -o alice -g alice /suite/rails-bundle
    cd /suite/gems
    as_user alice env MAKEFLAGS=-j4 gem install --local --no-document \
        --install-dir /suite/rails-bundle ./*.gem >/run/gems 2>&1 || {
        tail -n 40 /run/gems
        exit 1
    }
)
if [[ -x /suite/late-test ]]; then
    echo
    as_user alice /usr/bin/node /suite/check-late.mjs
    echo PARCELA-BROWSER-COMPLETE
    exit 0
fi
stage=/opt/parcela/staging/parcela
args=(install --account alice --account bob --streams 64 --port 32443)
"$stage" "${args[@]}" >/dev/null 2>/run/install
systemctl is-active --quiet parcela-edge
systemctl is-active --quiet parcela-issuer
echo
edge() { systemctl show -P MainPID parcela-edge; }
if [[ -f /sibling ]]; then
    # Only Alice touches Git. Both checkouts start at the same commit, with
    # a lighter web service in the worktree that will restart 100 times.
    repo() { as_user alice /usr/bin/git -C /home/alice/sample "$@"; }
    repo init --quiet -b main
    repo add parcela.yaml
    repo -c user.name=Alice -c user.email=alice@example.invalid commit --quiet -m fixture
    repo worktree add --quiet --detach /home/alice/sibling HEAD
    install -m644 -o alice -g alice /home/bob/sample/parcela.yaml /home/alice/sibling/parcela.yaml
    for checkout in sample sibling; do
        cat >>"/home/alice/$checkout/parcela.yaml" <<'YAML'
hooks:
  setup:
    command: 'pwd > "$PARCELA_DATA_DIR/checkout"'
YAML
    done
    original_edge=$(edge)
    as_user alice /usr/bin/node /suite/check-installed.mjs --sibling
    [[ $original_edge != 0 && $original_edge == "$(edge)" ]]
    echo 'PASS N2 systemd edge PID unchanged across 100 sibling cycles'
    echo PARCELA-BROWSER-COMPLETE
    exit 0
fi
# The browser driver runs as Alice. The guest executes a fixed sequence as
# Bob and as installer. It never executes a command from the browser driver.
coproc PROBE { as_user alice /usr/bin/node /suite/check-installed.mjs 3>&1 >&2; }
pid=$PROBE_PID
exec 7<&"${PROBE[0]}" 8>&"${PROBE[1]}"
expect() {
    local step
    read -r step <&7 && [[ $step == "$1" ]] || {
        echo "FAILED waiting for $1"
        exit 1
    }
}
# A new enrollment installs a different proof group. Start a new login for
# these commands, keeping the browsers and their original profiles intact.
account() {
    local login=$1 result
    shift
    expect "$login $*"
    if ! result=$(as_user "$login" parcela --json -C "/home/$login/sample" "$@"); then
        echo "FAILED $login $* cycle ${cycle:-0}"
        if [[ $1 == up ]]; then
            as_user "$login" parcela -C "/home/$login/sample" logs web | tail -n 20
        fi
        exit 1
    fi
    printf '%s\n' "${result//$'\n'/}" >&8
}
retained() {
    if as_user "$1" parcela --json -C "/home/$1/sample" up >/dev/null 2>/run/retained; then exit 1; fi
    grep -q retained_data /run/retained
}
account bob up
account bob ui
account bob down
for step in reenroll reinstall; do
    expect "$step"
    if [[ $step == reenroll ]]; then
        parcela install --disable alice >/dev/null 2>/run/disable
        parcela install --reenroll alice >/dev/null 2>/run/reenroll
    else
        parcela uninstall >/dev/null 2>/run/uninstall
        "$stage" "${args[@]}" >/dev/null 2>/run/reinstall
    fi
    retained alice
    echo '{}' >&8
    account alice ui
    account alice ui
    account alice up
    if [[ $step == reenroll ]]; then account alice down; fi
done
retained bob
account bob ui
original_edge=$(edge)
for cycle in {1..100}; do
    account bob up
    account bob down
done
[[ $original_edge == "$(edge)" ]]
echo 'PASS N2 systemd edge PID unchanged across 100 supervised cycles'
account alice status --wait
account alice down
wait "$pid"
echo PARCELA-BROWSER-COMPLETE
