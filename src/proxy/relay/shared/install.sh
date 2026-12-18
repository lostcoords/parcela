# Sudo runs only this fixed script. The map and unit bytes are arguments.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 022
root=/usr/local/libexec/parcela-lan
unit=/etc/systemd/system/parcela-lan
for path in "$root" "$unit.socket" "$unit.service" /run/parcela-lan; do
    if [ -e "$path" ] || [ -L "$path" ]; then
        echo "Refusing to replace $path" >&2
        exit 1
    fi
done
if getent passwd parcela-lan >/dev/null || getent group parcela-lan >/dev/null ||
   systemctl cat parcela-lan.socket >/dev/null 2>&1 || systemctl cat parcela-lan.service >/dev/null 2>&1; then
    echo "The parcela-lan name is already in use" >&2
    exit 1
fi
mkdir -p /usr/local/libexec
mkdir "$root"
cleanup() {
    systemctl disable --now parcela-lan.socket >/dev/null 2>&1 || :
    rm -f "$unit.socket" "$unit.service" "$root/parcela" "$root/map.json"
    rmdir "$root"
    systemctl daemon-reload
    for uid do
        rmdir "/run/parcela-lan/$uid" 2>/dev/null || :
    done
    rmdir /run/parcela-lan 2>/dev/null || :
    if [ "$created" = 1 ]; then
        userdel parcela-lan
        if getent group parcela-lan >/dev/null; then groupdel parcela-lan; fi
    fi
}
created=0
trap 'shift 4; cleanup "$@"' EXIT
useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin parcela-lan
created=1
install -m 755 -o root -g root "$1" "$root/parcela"
printf '%s\n' "$2" >"$root/map.json"
printf '%s' "$3" >"$unit.socket"
printf '%s' "$4" >"$unit.service"
systemctl daemon-reload
systemctl enable --now parcela-lan.socket
trap - EXIT
