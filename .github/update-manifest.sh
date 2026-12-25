#!/usr/bin/env bash
# Adds to a release what the app updates itself from: each system's program alone, gzipped, and
# update.json naming them, signed with VOZERIO_SIGNING_KEY. Usage: update-manifest.sh DIST vX.Y.Z
set -euo pipefail
cd "$(dirname "$0")/.."
dist=$1 tag=$2
linux="vozerio-$tag-linux-x86_64"
windows="vozerio-$tag-windows-x86_64"

tar -xzOf "$dist/$linux.tar.gz" vozerio | gzip -9n > "$dist/$linux.gz"
unzip -p "$dist/$windows.zip" vozerio.exe | gzip -9n > "$dist/$windows.exe.gz"

asset() {
    jq -n --arg name "$1" --arg sha256 "$(sha256sum "$dist/$1" | cut -d' ' -f1)" \
        --argjson size "$(stat -c %s "$dist/$1")" '$ARGS.named'
}
protocol=$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9]*\);.*/\1/p' crates/protocol/src/lib.rs)
jq -n --arg version "${tag#v}" --argjson protocol "$protocol" \
    --argjson linux "$(asset "$linux.gz")" --argjson windows "$(asset "$windows.exe.gz")" \
    '{version: $version, protocol: $protocol, assets: {"linux-x86_64": $linux, "windows-x86_64": $windows}}' \
    > "$dist/update.json"

key=$(mktemp)
trap 'rm -f "$key"' EXIT
printf '%s\n' "${VOZERIO_SIGNING_KEY:?the VOZERIO_SIGNING_KEY secret is missing}" > "$key"
# The app would refuse a release signed with any other key.
public=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n')
grep -q "\"$public\"" crates/app/src/update.rs || { echo "::error::VOZERIO_SIGNING_KEY does not match the app's key." >&2; exit 1; }
openssl pkeyutl -sign -rawin -inkey "$key" -in "$dist/update.json" -out "$dist/update.json.sig"
