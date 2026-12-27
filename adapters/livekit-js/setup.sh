#!/usr/bin/env bash
# Builds .envs/livekit-js-<release|main>/ with pinned versions.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/livekit-js-$target"
version=1.12.1
commit=c6630a5082d25b1633befe6f7812b37e7b3737aa
rtc=1.2.4
zod=4.6.7
pnpm=(npx -y pnpm@11.13.1)

case $target in
  release) key="$version $rtc $zod" ;;
  main) key="$commit" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
# One build at a time: checks may start in parallel.
mkdir -p "$(dirname "$env")"
exec 9>"$env.lock"
flock 9
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"

if [ "$target" = release ]; then
  echo '{"private":true,"type":"module"}' >"$env/package.json"
  (cd "$env" && npm install --ignore-scripts --no-audit --no-fund --save-exact \
    "@livekit/agents@$version" "@livekit/agents-plugin-sarvam@$version" "@livekit/rtc-node@$rtc" "zod@$zod")
else
  src="$env/src"
  git init -q "$src"
  git -C "$src" fetch -q --depth 1 https://github.com/livekit/agents-js.git "$commit"
  # Large model files are not needed to build the two packages under test.
  GIT_LFS_SKIP_SMUDGE=1 git -C "$src" checkout -q FETCH_HEAD
  (cd "$src" && COREPACK_ENABLE_DOWNLOAD_PROMPT=0 "${pnpm[@]}" install --frozen-lockfile --ignore-scripts \
    --filter '@livekit/agents-plugin-sarvam...' --filter '@livekit/agents-monorepo')
  # Only the JavaScript is built: the plugin's type build also needs packages used by its tests.
  (cd "$src/agents" && "${pnpm[@]}" exec tsup)
  (cd "$src/plugins/sarvam" && "${pnpm[@]}" exec tsup)
fi
printf %s "$key" >"$env/.ready"
