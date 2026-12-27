#!/usr/bin/env bash
# Reads one check as JSON on stdin and prints events as JSON lines.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
case "${1:-}" in
  release) target=$1 ;;
  *) echo "usage: run.sh <release>" >&2; exit 2 ;;
esac
exec "$here/../../.envs/sarvam-python-$target/bin/python" "$here/adapter.py"
