#!/usr/bin/env bash
# Builds .envs/agno-<target> from the pinned versions in <target>.txt.
set -euo pipefail
exec 1>&2
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
case "${1:-}" in
  release|main) target=$1 ;;
  *) echo "usage: setup.sh <release|main>"; exit 2 ;;
esac
env="$here/../../.envs/agno-$target"
lock="$here/$target.txt"
# One build at a time: checks may start in parallel.
mkdir -p "$(dirname "$env")"
exec 9>"$env.lock"
flock 9
cmp -s "$lock" "$env/installed.txt" && exit 0
uv venv --quiet --clear --python 3.12 "$env"
uv pip sync --quiet --python "$env/bin/python" "$lock"
cp "$lock" "$env/installed.txt"
