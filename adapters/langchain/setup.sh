#!/usr/bin/env bash
# Builds .envs/langchain-release from the pinned versions in release.txt.
set -euo pipefail
exec 1>&2
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[ "${1:-}" = release ] || { echo "usage: setup.sh release"; exit 2; }
env="$here/../../.envs/langchain-release"
lock="$here/release.txt"
# One build at a time: checks may start in parallel.
mkdir -p "$(dirname "$env")"
exec 9>"$env.lock"
flock 9
cmp -s "$lock" "$env/installed.txt" && exit 0
uv venv --quiet --clear --python 3.12 "$env"
uv pip sync --quiet --python "$env/bin/python" "$lock"
cp "$lock" "$env/installed.txt"
