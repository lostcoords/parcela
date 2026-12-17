#!/bin/bash
# A fixed synthetic PR only. Never accept a checkout, PR URL or executable.
# scripts/check-pr-vm ARCH_BOOTSTRAP LSOF_PACKAGE
set -euo pipefail
[[ $PPID == 1 && ${TMPDIR:-} == /dev/shm ]] || { echo "Use the guarded review entry point" >&2; exit 2; }
[[ $# == 2 && $EUID != 0 ]] || {
    echo "Usage (non-root): $0 ARCH_BOOTSTRAP LSOF_PACKAGE" >&2
    exit 2
}
base=$(cd "$(dirname "$0")/../.." && pwd)
guest="$base/scripts/live/pr-guest.sh"
# shellcheck source=scripts/live/arch-vm.sh
source "$base/scripts/live/arch-vm.sh"

# Build a synthetic Git-backed repository with no connection to the caller.
# Only the two reviewed files go into the RAM disk. No VCS state or credentials.
(
    cd "$tmp"
    fixture() {
        env -i PATH="$PATH" HOME="$tmp" JJ_USER=Reviewer JJ_EMAIL=reviewer@example.test jj "$@"
    }
    fixture git init --no-colocate source
    cd source
    cat >parcela.yaml <<'YAML'
version: 1
project: review
services:
  web:
    http: {healthcheck: /}
    command: caddy file-server --root public --listen 127.0.0.1:$PORT
YAML
    mkdir public
    echo base >public/index.html
    fixture commit -m "test: create base"
    echo reviewed >public/index.html
    fixture commit -m "test: change preview"
    head=$(fixture log -r @- --no-graph -T commit_id)
    parent=$(fixture log -r @-- --no-graph -T commit_id)
    [[ $head != "$parent" && $head =~ ^[0-9a-f]{40}$ && $parent =~ ^[0-9a-f]{40}$ ]]
    # The static example uses synthetic SHAs. Bind it to the actual commits
    # and exercise rejection on a changed remote head before running anything.
    example="$base/examples/pr-review"
    python3 -I - "$example/request.json" "$head" "$parent" <<'PY'
import json, sys
from pathlib import Path
pr = json.loads(Path(sys.argv[1]).read_text())
pr['head']['sha'], pr['base']['sha'] = sys.argv[2:]
Path('../current.json').write_text(json.dumps(pr))
pr['head']['sha'] = pr['base']['sha']
Path('../stale.json').write_text(json.dumps(pr))
PY
    inspect=(python3 -I "$example/inspect_pr.py" --repo-id 123 --author-id 765 --number 42 --base main)
    "${inspect[@]}" <../current.json >../previous.json
    if "${inspect[@]}" --previous ../previous.json <../stale.json >/dev/null 2>&1; then
        echo "Changed PR commit accepted" >&2
        exit 1
    fi
    "${inspect[@]}" --previous ../previous.json <../current.json >/dev/null
    # Dirty the working tree. A directory copy would serve the wrong page.
    echo unreviewed >public/index.html
    mkdir -p "$root/fixture/public"
    for file in parcela.yaml public/index.html; do
        fixture file show -r "$head" "$file" >"$root/fixture/$file"
    done
    (cd "$root/fixture" && sha256sum parcela.yaml public/index.html >../fixture.sha256)
    echo "PASS rejected stale request and staged the pinned fixture commit $head"
)

# The guest keeps serving until its host-side deadline. A successful guest
# exit, signal or boot failure must never count as success.
pack_guest
# Only the trusted synthetic driver can simulate this confirmation.
python3 -I -B "$base/examples/pr-review/fixture_approval.py" "$tmp" "$kernel"
status=0
run_guest 20 1 || status=$?
if [[ $status != 124 || -e $tmp/qemu.pid ]] || ! grep -q '^PARCELA-PREVIEW-READY' "$tmp/log"; then
    tail -n 40 "$tmp/log" >&2
    exit 1
fi
grep '^PASS ' "$tmp/log"
# The guest has no writable disk. Remove host staging and verify it is gone.
discard_guest
trap - EXIT
[[ ! -e $tmp ]]
echo 'PASS 20-second host deadline reaped QEMU and discarded staging'
