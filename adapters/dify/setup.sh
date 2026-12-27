#!/usr/bin/env bash
# Builds .envs/dify-<release|main>/ with the plugin source and its locked dependencies.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/dify-$target"
# Release: the package published on the Dify Marketplace, checked by hash.
package="sarvamai/sarvam:0.0.2@ec404e3843983a0cc0dd956f30670481649d90348dd491281b16ddbd747e7388"
sha256=5454a94e146fd29739ad39564d94f1510c0ab17aca650f0ad4d3231c3854c974
commit=0fcbbb9fc583ab6184b69815d82fed0392496520

case $target in
  release) key="$package $sha256" ;;
  main) key="$commit" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"

if [ "$target" = release ]; then
  curl -sSfL -o "$env/plugin.difypkg" "https://marketplace.dify.ai/api/v1/plugins/download?unique_identifier=$package"
  echo "$sha256  $env/plugin.difypkg" | sha256sum -c -
  mkdir "$env/plugin"
  python3 -I -m zipfile -e "$env/plugin.difypkg" "$env/plugin"
else
  git init -q "$env/plugin"
  git -C "$env/plugin" fetch -q --depth 1 https://github.com/sarvamai/dify-plugin-sarvam.git "$commit"
  git -C "$env/plugin" checkout -q FETCH_HEAD
fi
uv export -q --project "$env/plugin" --frozen --no-dev --no-emit-project -o "$env/requirements.txt"
uv venv -q --python 3.12 "$env/venv"
uv pip install -q --compile-bytecode --python "$env/venv/bin/python" -r "$env/requirements.txt"
printf %s "$key" >"$env/.ready"
