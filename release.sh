#!/usr/bin/env bash
# Cuts a release: ./release.sh 0.0.3
set -euo pipefail
cd "$(dirname "$0")"

version=${1:-}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Usage: ./release.sh X.Y.Z" >&2; exit 1; }
[[ $(git branch --show-current) == main ]] || { echo "Switch to the main branch first." >&2; exit 1; }
git diff --quiet HEAD || { echo "There are uncommitted changes. Commit them first." >&2; exit 1; }
git fetch --quiet --tags origin
if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
    echo "Version $version already exists." >&2
    exit 1
fi

sed -i "0,/^version = \".*\"/s//version = \"$version\"/" Cargo.toml
cargo update --workspace --quiet
if ! git diff --quiet; then
    git commit --quiet -m "chore: release $version" Cargo.toml Cargo.lock
fi
git tag -a "v$version" -m "Vozerio $version"
git push --atomic origin main "v$version"
echo "Version $version is on its way. Follow it in the GitHub Actions tab."
