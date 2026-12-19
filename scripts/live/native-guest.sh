#!/bin/bash
# This test is destructive only inside a newly booted, disposable guest.
set -Eeuo pipefail
[[ $EUID == 0 && $PPID == 1 && $0 == /check ]] && grep -qw parcelavm /proc/cmdline || exit 2
report_failure() {
    echo "FAILED line $1"
    journalctl -b --no-pager -n 30 -u parcela-edge -u parcela-issuer -u parcela-https.socket
    exit 1
}
trap 'report_failure "$LINENO"' ERR
export PATH=/usr/local/bin:/usr/bin HOME=/root PARCELA_NO_TRUST=1 PARCELA_NO_UPDATE=1 DO_NOT_TRACK=1
mkdir -p /var/tmp /var/log /var/lib /usr/local/bin
chmod 1777 /tmp /var/tmp
ip link set lo up
for module in /inet_diag.ko /tcp_diag.ko; do
    if [[ -f $module ]]; then insmod "$module"; fi
done
useradd -m alice
useradd -m bob
useradd -m charlie
[[ ! -e /usr/local/bin/parcela ]]
! command -v caddy || exit 1
stage=/opt/parcela/staging/parcela
args=(install --account alice --account bob --max-runs 1 --streams 32 --port 32443)
as_user() {
    local user=$1
    shift
    setpriv --reuid="$user" --regid="$user" --init-groups env HOME="/home/$user" USER="$user" "$@"
}
reject() {
    if "$@" >/run/negative 2>&1; then echo 'unexpected success'; exit 1; fi
}
check_change() {
    python -c 'import json,sys
result=json.load(sys.stdin)
assert result["changed"] == (sys.argv[1]=="yes")
assert result["pending_stage"] is None' "$1"
}
edge_pid() { systemctl show -P MainPID parcela-edge; }
issuer_pid() { systemctl show -P MainPID parcela-issuer; }
cd /
reject as_user alice "$stage" "${args[@]}"
# An unrelated listener at the desired address must stay in place.
systemd-socket-activate -l "127.0.0.1:32443" -a /usr/bin/cat >/dev/null 2>&1 &
holder=$!
for _ in {1..50}; do ss -H -ltn "sport = :32443" | grep -q . && break; sleep .02; done
reject "$stage" "${args[@]}"
kill -0 "$holder"
kill "$holder"
wait "$holder" || true
mkdir -p /etc/systemd/system/parcela-https.socket.d
printf '[Socket]\nListenStream=127.0.0.1:32444\n' >/etc/systemd/system/parcela-https.socket.d/orphan.conf
reject "$stage" "${args[@]}"
rm /etc/systemd/system/parcela-https.socket.d/orphan.conf
rmdir /etc/systemd/system/parcela-https.socket.d
"$stage" "${args[@]}" --plan | check_change yes
[[ ! -e /etc/parcela && ! -e /var/lib/parcela && ! -e /etc/systemd/system/parcela-edge.service ]]
echo
echo 'PASS occupied listener preserved and clean plan made no changes'
"$stage" "${args[@]}" >/run/initial
check_change yes </run/initial
[[ -x /usr/local/bin/parcela && -S /run/parcela/issuer/sign.sock && -S /run/parcela/edge/control.sock ]]
[[ $(ss -H -ltn "sport = :32443" | wc -l) == 2 ]]
[[ $(ss -H -ltn "sport = :443 or sport = :80" | wc -l) == 0 ]]
systemctl is-active --quiet parcela-edge
systemctl is-active --quiet parcela-issuer
edge=$(edge_pid)
signer=$(issuer_pid)
[[ $edge -gt 1 && $signer -gt 1 && $edge != "$signer" ]]
[[ $(stat -c %U /proc/"$edge") == parcela-edge && $(stat -c %U /proc/"$signer") == parcela-issuer ]]
reject as_user alice cat /var/lib/parcela/signer/issuer.pem
reject as_user parcela-edge cat /var/lib/parcela/signer/issuer.pem
reject as_user parcela-issuer cat /var/lib/parcela/maintenance/root.pem
reject as_user parcela-issuer test -w /var/lib/parcela/edge/registry.sqlite3
as_user parcela-issuer test -r /var/lib/parcela/edge/registry.sqlite3
as_user parcela-issuer test -r /var/lib/parcela/signer/issuer.pem
echo 'PASS fresh two-account provisioning, exact activated listeners and private service roles'
parcela "${args[@]}" | check_change no
[[ $edge == "$(edge_pid)" && $signer == "$(issuer_pid)" ]]
echo 'PASS idempotent install keeps service processes'
[[ $(as_user alice parcela trust --print) == /etc/parcela/root.crt ]]
as_user alice parcela trust --export | python -c 'import sys; assert sys.stdin.buffer.read() == open("/etc/parcela/root.crt","rb").read()'
reject as_user alice parcela trust
reject as_user alice parcela __edge
reject as_user alice parcela __issuer
first_root=$(sha256sum /etc/parcela/root.crt)
first_key=$(sha256sum /var/lib/parcela/signer/issuer.pem)
parcela install --rotate-intermediate --plan | check_change yes
[[ "$first_key" == "$(sha256sum /var/lib/parcela/signer/issuer.pem)" ]]
parcela install --rotate-intermediate | check_change yes
[[ $edge == "$(edge_pid)" && $signer != "$(issuer_pid)" ]]
[[ "$first_root" == "$(sha256sum /etc/parcela/root.crt)" && "$first_key" != "$(sha256sum /var/lib/parcela/signer/issuer.pem)" ]]
signer=$(issuer_pid)
echo 'PASS inspect and export root without trust, rotate signer alone'
# Keep a real login holding the old supplementary GID after groupdel.
# A single disable/enroll request must not reuse it or disclose the new proof.
useradd -m diana
parcela install --account diana >/run/former
former=$(python -c 'import json; print(next(a["state"] for a in json.load(open("/run/former"))["accounts"] if a["login"]=="diana"))')
group=$(stat -c %G "$former/../proof")
# shellcheck disable=SC2016  # The child must read the original login environment.
as_user diana bash -ec '
    test -r "$1/../proof"
    touch "$HOME/live"
    for _ in {1..400}; do
        if [[ -s /run/next-proof ]]; then
            test ! -r "$(cat /run/next-proof)"
            exit
        fi
        sleep .05
    done
    exit 1
' _ "$former" &
former_login=$!
for _ in {1..100}; do [[ ! -e /home/diana/live ]] || break; sleep .05; done
[[ -f /home/diana/live && $group == parcela-* ]]
groupdel "$group"
parcela install --disable diana --account charlie >/run/more
python -c 'import json, pathlib; print(pathlib.Path(next(a["state"] for a in json.load(open("/run/more"))["accounts"] if a["login"]=="charlie")).parent / "proof")' >/run/next-proof
as_user charlie test -r "$(cat /run/next-proof)"
wait "$former_login"
echo 'PASS missing enrollment group remains reserved during a combined disable and enroll'
[[ $edge == "$(edge_pid)" && $signer == "$(issuer_pid)" ]]
parcela install --disable charlie >/run/disabled
parcela install --reenroll charlie >/run/reenrolled
python - <<'PY'
import json
def item(name):
    return next(a for a in json.load(open("/run/"+name))["accounts"] if a["login"]=="charlie")
assert not item("disabled")["enabled"]
assert item("more")["state"]!=item("reenrolled")["state"]
PY
echo 'PASS live enrollment, disable and new identity'
as_user alice env PATH= /usr/local/bin/parcela -C /home/alice --json status --worktrees >/run/discovery
! compgen -G "/var/lib/parcela/accounts/*/state/workspaces.sqlite3" || exit 1
SHELL_A_ONLY=private SSH_AUTH_SOCK=/run/no-credentials-here python -u /native-accounts.py
python -u /native-health.py
python -u /native-inputs.py
as_user alice python -u /native-worktrees.py
parcela install --account alice --max-runs 2 >/run/personal-policy
as_user alice python -u /native-settings.py
python -u /native-teardown.py
first=$(sha256sum /etc/parcela/root.crt)
as_user alice touch /home/alice/kept
parcela uninstall --plan | check_change yes
parcela uninstall | check_change yes
[[ ! -e /usr/local/bin/parcela && ! -e /etc/parcela/root.crt && -f /home/alice/kept ]]
[[ $(ss -H -ltn "sport = :32443" | wc -l) == 0 ]]
"$stage" uninstall | check_change no
"$stage" install --account alice --account bob --port 443 --backend-first 28641 --backend-last 28641 | check_change yes
[[ $(sha256sum /etc/parcela/root.crt) != "$first" && -f /home/alice/kept ]]
echo 'PASS clean uninstall and reinstall retain source, release sockets and rotate CA'
[[ $(ss -H -ltn "sport = :443" | wc -l) == 2 ]]
[[ $(ss -H -ltn "sport = :80 or sport = :32443" | wc -l) == 0 ]]
[[ $(ss -H -lun "sport = :443" | wc -l) == 0 ]]
python -u /native-waiters.py

# Only this RAM-only, network-free VM advances its real-time clock.
# Expiry before preflight must leave the installation receipt untouched.
policy=/etc/parcela/machine.yaml
journal=/var/lib/parcela/installation.json
issuer_key=/var/lib/parcela/signer/issuer.pem
anchor=$(sha256sum /etc/parcela/root.crt)
advance_clock() { date -u -s "@$(( $(date -u +%s) + 181*86400 ))" >/dev/null; }
before=$(sha256sum "$policy" "$journal" "$issuer_key")
advance_clock
reject parcela install --account bob --max-runs 2 --plan
grep -Fq 'install --rotate-intermediate' /run/negative
reject parcela install --account bob --max-runs 2
[[ $before == "$(sha256sum "$policy" "$journal" "$issuer_key")" ]]
parcela install --rotate-intermediate | check_change yes
[[ $anchor == "$(sha256sum /etc/parcela/root.crt)" ]]
echo 'PASS expired intermediate blocks mutation before journaling and rotates under the same root'

# Keep the final policy pathname busy until an installation has reached
# Ready. Drop the temporary bind and let its signer expire before retry.
mount --bind "$policy" "$policy"
reject parcela install --account bob --max-runs 2
umount "$policy"
python -c 'import sys,json; assert json.load(open(sys.argv[1]))["pending"]["stage"]=="ready"' "$journal"
before=$(sha256sum "$policy" "$journal" "$issuer_key")
reject parcela install --rotate-intermediate
advance_clock
reject parcela install
grep -Fq 'install --rotate-intermediate' /run/negative
parcela install --rotate-intermediate --plan >/run/resume
python -c 'import json; p=json.load(open("/run/resume")); assert p["resuming"] and p["rotate_intermediate"] and p["pending_stage"]=="ready"'
[[ $before == "$(sha256sum "$policy" "$journal" "$issuer_key")" ]]
parcela install --rotate-intermediate | check_change yes
parcela install --account bob --max-runs 2 | check_change no
[[ $anchor == "$(sha256sum /etc/parcela/root.crt)" ]]
echo 'PASS expired pending installation resumes only after explicit approval to rotate'

parcela uninstall | check_change yes
[[ $(ss -H -ltn "sport = :443" | wc -l) == 0 ]]
echo PARCELA-NATIVE-COMPLETE
