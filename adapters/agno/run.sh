#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
case "${1:-}" in
  release|main) target=$1 ;;
  *) echo "usage: run.sh <release|main>" >&2; exit 2 ;;
esac
"$here/setup.sh" "$target"
exec "$here/../../.envs/agno-$target/bin/python" "$here/adapter.py"
