#!/bin/bash
# Offline synthetic fixture. No checkout, URL, command or connection parameters.
set -euo pipefail
[[ $PPID == 1 && ${TMPDIR:-} == /dev/shm ]] || { echo "Use the guarded review entry point" >&2; exit 2; }
if [[ ${1:-} == --browser ]]; then
    shift
    probe=route-browser.py
else
    probe=route-probe.py
fi
[[ $# == 2 && $EUID != 0 ]] || {
    echo "Usage (non-root): $0 ARCH_BOOTSTRAP PYTHON_PACKAGE" >&2
    exit 2
}
base=$(cd "$(dirname "$0")/../.." && pwd)
guest=$base/examples/pr-review/route-guest.sh
# shellcheck source=scripts/live/arch-vm.sh
source "$base/scripts/live/arch-vm.sh"
install -m644 "$base/examples/pr-review/route-guest.py" "$root/fixture.py"
# The gateway only exercises the fixed HTTP service. No guest CLI is needed.
rm "$root/usr/local/bin/"{parcela,caddy}
pack_guest
umask 077
timeout -k 3 60 env -i PATH="$PATH" HOME="$tmp" python3 -IB \
    "$base/examples/pr-review/$probe" "$tmp" "$kernel"
discard_guest
trap - EXIT
[[ ! -e $tmp ]]
echo "PASS guests reaped and staging discarded" >&2
