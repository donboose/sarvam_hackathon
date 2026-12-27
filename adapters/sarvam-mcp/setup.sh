#!/usr/bin/env bash
# Builds .envs/sarvam-mcp-<release|main>/ with pinned versions.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/sarvam-mcp-$target"
version=0.3.2
commit=92eecc82ad34e8f907d4d0904f36586f346b41c2
# Dependencies are resolved as of this date, so rebuilds pick the same versions.
before=2026-12-27T00:00:00Z

case $target in
  release) package="sarvam-mcp==$version" ;;
  main) package="sarvam-mcp @ git+https://github.com/sarvamai/sarvam-mcp@$commit" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
key="$package $before"
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
uv venv -q --python 3.12 "$env"
uv pip install -q --compile-bytecode --python "$env/bin/python" --exclude-newer "$before" "$package"
printf %s "$key" >"$env/.ready"
