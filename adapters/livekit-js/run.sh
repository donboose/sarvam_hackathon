#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: run.sh <release|main>}
here=$(cd "$(dirname "$0")" && pwd)
env="$here/../../.envs/livekit-js-$target"
"$here/setup.sh" "$target"
# ES modules resolve packages relative to their own file, so the script runs from the environment.
dir=$env
[ "$target" = main ] && dir=$env/src/plugins/sarvam
cp "$here/adapter.mjs" "$dir/.adapter.$$.mjs"
mv "$dir/.adapter.$$.mjs" "$dir/adapter.mjs"
# The framework logs to stdout, so events go out on fd 3 and stdout is sent to stderr.
exec node "$dir/adapter.mjs" 3>&1 1>&2
