#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: run.sh <release|main>}
here=$(cd "$(dirname "$0")" && pwd)
"$here/setup.sh" "$target"
exec "$here/../../.envs/sarvam-mcp-$target/bin/python" "$here/adapter.py"
