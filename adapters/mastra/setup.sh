#!/usr/bin/env bash
# Builds .envs/mastra-<release|main>/ with pinned versions.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/mastra-$target"
voice=1.1.5
core=1.91.0
zod=4.6.7
commit=e6a699d373f680dbc07f0c46c717f721b1517555
pnpm=(npx -y pnpm@11.21.0)

case $target in
  release) key="$voice $core $zod" ;;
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
    "@mastra/voice-sarvam@$voice" "@mastra/core@$core" "zod@$zod")
else
  # A sparse checkout: the repository is large and only two packages are under test.
  src="$env/src"
  git init -q "$src"
  git -C "$src" remote add origin https://github.com/mastra-ai/mastra.git
  git -C "$src" sparse-checkout init --cone
  git -C "$src" sparse-checkout set voice/sarvam packages/core packages/schema-compat \
    packages/_config packages/_types-builder packages/_internal-core \
    packages/_internals/auth packages/_internals/deployer packages/_internals/voice \
    packages/_external-types packages/_llm-recorder packages/_test-utils packages/_vendored \
    patches scripts
  git -C "$src" fetch -q --depth 1 --filter=blob:none origin "$commit"
  git -C "$src" checkout -q FETCH_HEAD
  (cd "$src" && export COREPACK_ENABLE_DOWNLOAD_PROMPT=0 &&
    "${pnpm[@]}" install --frozen-lockfile --ignore-scripts \
      --filter '@mastra/voice-sarvam...' --filter '@mastra/core...' &&
    # Only the workspace packages that end up in the two builds, dependencies first. Their
    # configs type-check after bundling, which needs far more of the repository; --on-success
    # replaces that step.
    "${pnpm[@]}" --filter './packages/_vendored/*' run build &&
    for name in @internal/core @internal/auth @internal/deployer @mastra/schema-compat @internal/voice @mastra/core; do
      "${pnpm[@]}" --filter "$name" exec tsdown --config tsdown.config.ts --no-dts --on-success true || exit 1
    done &&
    "${pnpm[@]}" --filter '@mastra/voice-sarvam' exec tsdown --config tsdown.config.ts --no-dts --on-success true)
  # One place from which both packages resolve.
  mkdir -p "$env/app/node_modules/@mastra"
  ln -s ../../../src/voice/sarvam "$env/app/node_modules/@mastra/voice-sarvam"
  ln -s ../../../src/packages/core "$env/app/node_modules/@mastra/core"
fi
printf %s "$key" >"$env/.ready"
