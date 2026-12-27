#!/usr/bin/env bash
# Builds .envs/sarvam-python-<target> from the pinned versions in <target>.txt.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
case "${1:-}" in
  release) target=$1 ;;
  *) echo "usage: setup.sh <release>" >&2; exit 2 ;;
esac
env="$here/../../.envs/sarvam-python-$target"
lock="$here/$target.txt"
cmp -s "$lock" "$env/installed.txt" && exit 0
uv venv --quiet --clear --python 3.12 "$env"
uv pip sync --quiet --python "$env/bin/python" "$lock"
cp "$lock" "$env/installed.txt"
