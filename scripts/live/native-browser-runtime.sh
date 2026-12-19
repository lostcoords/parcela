#!/bin/bash
# Sourced by trusted, offline KVM checks only.
: "${base:?}" "${guest:?}" "${root:?}" "${tmp:?}"
umask 022
# Stage only root-owned Arch runtime files. No browser profile, browser wrapper,
# host fonts configuration, installed npm tree or desktop integration.
stage() {
    local file=$1
    [[ -f $file && $(stat -Lc %u "$file") == 0 ]] || {
        echo "Missing or untrusted guest dependency: $file" >&2
        exit 2
    }
    if [[ ! -e $root$file ]]; then install -Dm"$2" "$file" "$root$file"; fi
}
runtime=(/usr/bin/{certutil,node} /usr/lib/{libsoftokn3,libfreebl3,libfreeblpriv3,libnssckbi}.so
         /usr/lib/chromium/chromium /opt/brave-bin/brave)
for dir in /usr/lib/chromium /opt/brave-bin; do
    runtime+=("$dir/chrome_crashpad_handler")
    for file in "$dir"/*.pak "$dir"/{locales/en-US.pak,icudtl.dat,v8_context_snapshot.bin}; do
        stage "$file" 644
    done
done
if [[ $guest == "$base/scripts/live/native-browser.sh" ]]; then
    # Use Arch's Ruby and build tools. Only copy packaged headers, Ruby stdlib
    # and linker inputs from root-owned paths. Build extensions inside the guest.
    stage /usr/bin/gem 755
    runtime+=(/usr/bin/{ruby,gcc,as,ld,make} /usr/lib/gcc/*/*/{cc1,collect2,lto-wrapper,lto1}
              /usr/lib/ruby/*/*-linux/{openssl,psych,zlib}.so)
    pacman -Qlq ruby rubygems gcc glibc linux-api-headers zlib libxcrypt gmp libatomic |
        grep -vE '(/$|/doc/|/include/c\+\+/|/gcc/.*/32/)' |
        grep -E '^/usr/(include/|lib/ruby/|lib/gcc/.*/include/|lib/(gcc/.*/)?[^/]+\.(a|o|so)$)' >"$tmp/ruby"
    xargs -d '\n' stat -Lc %u <"$tmp/ruby" | awk '$1 != 0 { exit 1 }'
    xargs -d '\n' cp -L --parents --update=none -t "$root" <"$tmp/ruby"
fi
for file in "${runtime[@]}"; do stage "$file" 755; done
env -i PATH=/usr/bin /usr/bin/ldd "${runtime[@]}" >"$tmp/libs"
if grep 'not found' "$tmp/libs" >&2; then exit 2; fi
while read -r file; do
    [[ $file == /usr/lib/* || $file == /usr/lib64/* ]] || exit 2
    stage "$file" 755
done < <(awk '$2=="=>" {print $3}' "$tmp/libs" | sort -u)
stage /usr/share/fonts/noto/NotoSans-Regular.ttf 644
mkdir -p "$root/etc/fonts"
echo '<fontconfig><dir>/usr/share/fonts</dir><cachedir>/var/cache/fontconfig</cachedir></fontconfig>' >"$root/etc/fonts/fonts.conf"

# Seed npm's cache once with npm ci --ignore-scripts in tests/fixtures/hmr.
# Rebuild from the lockfile here so we cannot bundle local files from node_modules.
mkdir "$root/suite"
install -m644 "$base/scripts/live/native-app.py" "$root/suite/"
install -m644 "$base"/tests/fixtures/hmr/{package.json,package-lock.json,browser.mjs,*-installed.mjs} "$root/suite/"
(cd "$root/suite" && PATH=/usr/bin npm ci --offline --ignore-scripts --no-audit --no-fund --userconfig=/dev/null >/dev/null)
