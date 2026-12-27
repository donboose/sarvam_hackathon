#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: run.sh <release|main>}
here=$(cd "$(dirname "$0")" && pwd)
"$here/setup.sh" "$target"
env="$here/../../.envs/dify-$target"
PYTHONDONTWRITEBYTECODE=1 exec "$env/venv/bin/python" "$here/adapter.py" "$env/plugin"
