set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
unit=/etc/systemd/system/parcela-lan
root=/usr/local/libexec/parcela-lan
# Never remove manually substituted units.
test "$(cat "$unit.socket")" = "$(printf '%s' "$1")"
test "$(cat "$unit.service")" = "$(printf '%s' "$2")"
shift 2
systemctl disable --now parcela-lan.socket
systemctl stop parcela-lan.service
# Wait for each account Caddy to withdraw its own socket. Never remove
# another account's files or hand their socket group to a different user.
for uid do
    path="/run/parcela-lan/$uid"
    attempts=0
    while test -d "$path" && ! rmdir "$path" 2>/dev/null; do
        attempts=$((attempts + 1))
        if test "$attempts" -ge 10; then
            echo "LAN relay stopped. Close shared listeners for UID $uid and retry removal." >&2
            exit 1
        fi
        sleep 1
    done
done
if test -d /run/parcela-lan; then rmdir /run/parcela-lan; fi
rm "$unit.socket" "$unit.service" "$root/parcela" "$root/map.json"
rmdir "$root"
systemctl daemon-reload
userdel parcela-lan
if getent group parcela-lan >/dev/null; then groupdel parcela-lan; fi
