#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[ "${1:-}" = release ] || { echo "usage: run.sh release" >&2; exit 2; }
"$here/setup.sh" release
exec "$here/../../.envs/langchain-release/bin/python" "$here/adapter.py"
