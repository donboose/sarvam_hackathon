#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: run.sh <release|main>}
here=$(cd "$(dirname "$0")" && pwd)
env="$here/../../.envs/vercel-$target"
"$here/setup.sh" "$target"
# ES modules resolve packages relative to their own file, so the script runs from the environment.
cp "$here/adapter.mjs" "$env/.adapter.$$.mjs"
mv "$env/.adapter.$$.mjs" "$env/adapter.mjs"
exec node "$env/adapter.mjs"
