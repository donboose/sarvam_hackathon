#!/usr/bin/env bash
# Builds .envs/sarvam-js-release/ with a pinned version. There is no public source for a main target.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/sarvam-js-$target"
version=1.1.25
# Dependencies are resolved as of this date, so rebuilds pick the same versions.
before=2026-12-27T00:00:00Z

case $target in
  release) key="$version $before" ;;
  main) echo "sarvamai has no public source repository"; exit 2 ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"
echo '{"private":true}' >"$env/package.json"
(cd "$env" && npm install --ignore-scripts --no-audit --no-fund --save-exact --before="$before" "sarvamai@$version")
printf %s "$key" >"$env/.ready"
