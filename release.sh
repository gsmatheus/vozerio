#!/usr/bin/env bash
# Lança uma versão: ./release.sh 0.0.2
set -euo pipefail
cd "$(dirname "$0")"

versao=${1:-}
[[ $versao =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Uso: ./release.sh X.Y.Z" >&2; exit 1; }
[[ $(git branch --show-current) == main ]] || { echo "Vá para a branch main antes." >&2; exit 1; }
git diff --quiet HEAD || { echo "Há mudanças sem commit. Faça o commit antes." >&2; exit 1; }
git fetch --quiet --tags origin
if git rev-parse -q --verify "refs/tags/v$versao" >/dev/null; then
    echo "A versão $versao já existe." >&2
    exit 1
fi

sed -i "0,/^version = \".*\"/s//version = \"$versao\"/" Cargo.toml
cargo update --workspace --quiet
if ! git diff --quiet; then
    git commit --quiet -m "Versão $versao" Cargo.toml Cargo.lock
fi
git tag -a "v$versao" -m "Vozerio $versao"
git push --atomic origin main "v$versao"
echo "Versão $versao a caminho. Acompanhe na aba Actions do GitHub."
