#!/usr/bin/env bash
# Builds .envs/n8n-<release|main>/ with pinned versions. n8n-core and n8n-workflow are the ones n8n 2.49.9 ships.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/n8n-$target"
version=0.2.0
commit=b18bfdf8fb0ebe338757865148c6f6d09440e754
# zod is the version the n8n monorepo pins; a newer one breaks n8n-workflow.
deps=(n8n-core@2.49.9 n8n-workflow@2.49.7 zod@3.25.67)
npm_install=(npm install --ignore-scripts --no-audit --no-fund --save-exact)

case $target in
  release) key="$version ${deps[*]}" ;;
  main) key="$commit ${deps[*]}" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"
echo '{"private":true}' >"$env/package.json"

if [ "$target" = release ]; then
  package="n8n-nodes-sarvam@$version"
else
  src="$env/src"
  git init -q "$src"
  git -C "$src" fetch -q --depth 1 https://github.com/sarvamai/n8n-sarvam-node.git "$commit"
  git -C "$src" checkout -q FETCH_HEAD
  (cd "$src" && npm ci --ignore-scripts --no-audit --no-fund && npx --no-install tsc && npm pack --ignore-scripts --pack-destination "$env")
  package=$(ls "$env"/n8n-nodes-sarvam-*.tgz)
fi
(cd "$env" && "${npm_install[@]}" --legacy-peer-deps "$package" "${deps[@]}")
printf %s "$key" >"$env/.ready"
