#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: run.sh <release|main>}
here=$(cd "$(dirname "$0")" && pwd)
"$here/setup.sh" "$target"
exec node "$here/adapter.mjs" "$here/../../.envs/bifrost-$target/bifrost-http"
