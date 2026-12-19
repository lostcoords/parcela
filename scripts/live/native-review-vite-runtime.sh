#!/bin/bash
# Sourced in the trusted review image builder's extraction subshell.
set -euo pipefail
: "${base:?}" "${tmp:?}" "${root:?}"

# Keep the signed bootstrap libraries when present. Fill gaps only from
# root-owned Arch files, with no host loader overrides or Node options.
stage_node() {
    local file=$1
    [[ -f $file && $(stat -Lc %u "$file") == 0 ]] || {
        echo "Missing or untrusted guest dependency: $file" >&2
        exit 2
    }
    if [[ ! -e $root$file ]]; then install -Dm755 "$file" "$root$file"; fi
}
stage_node /usr/bin/node
env -i PATH=/usr/bin /usr/bin/ldd /usr/bin/node >"$tmp/node-libs"
if grep 'not found' "$tmp/node-libs" >&2; then exit 2; fi
while read -r file; do
    [[ $file == /usr/lib/* || $file == /usr/lib64/* ]] || exit 2
    stage_node "$file"
done < <(awk '$2=="=>" {print $3}' "$tmp/node-libs" | sort -u)

# Rebuild from the locked fixture and npm's offline cache. The browser
# runs on the host. No checkout node_modules or npm state goes in.
mkdir "$tmp/npm"
cd "$tmp/npm"
install -m644 "$base"/tests/fixtures/hmr/{package.json,package-lock.json} .
env -i PATH=/usr/bin HOME="$tmp" npm ci --offline --ignore-scripts --no-audit --no-fund \
    --no-bin-links --no-update-notifier --logs-max=0 --userconfig=/dev/null \
    --cache="${npm_config_cache:-$HOME/.npm}" >/dev/null
rm -r -- node_modules/{playwright,playwright-core} node_modules/.package-lock.json
install -Dm644 "$base/scripts/live/native-review-vite.mjs" "$root/vite/serve.mjs"
mv node_modules "$root/vite/"
