#!/usr/bin/env bash
# Builds .envs/vercel-<release|main>/ with pinned versions.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/vercel-$target"
version=0.4.8
commit=e2decc423914fba53822f7fe5a594fcf9ca9107a
deps=(ai@7.1.21 zod@4.6.7)
npm_install=(npm install --ignore-scripts --no-audit --no-fund --save-exact)

case $target in
  release) key="$version ${deps[*]}" ;;
  main) key="$commit ${deps[*]}" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"
echo '{"private":true,"type":"module"}' >"$env/package.json"

if [ "$target" = release ]; then
  package="sarvam-ai-sdk@$version"
else
  src="$env/src"
  git init -q "$src"
  git -C "$src" fetch -q --depth 1 https://github.com/sarvamai/sarvam-ai-sdk.git "$commit"
  git -C "$src" checkout -q FETCH_HEAD
  (cd "$src" && "${npm_install[@]}" && npx --no-install tsdown && npm pack --ignore-scripts --pack-destination "$env")
  package=$(ls "$env"/sarvam-ai-sdk-*.tgz)
fi
(cd "$env" && "${npm_install[@]}" "$package" "${deps[@]}")
printf %s "$key" >"$env/.ready"
