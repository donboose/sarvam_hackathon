#!/usr/bin/env bash
# Puts the gateway binary in .envs/bifrost-<release|main>/bifrost-http. The release is the
# published binary; main is built from source, without the web interface.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/bifrost-$target"
version=2.9.2
sha256=0ab36917e5d065dd2c202b8694bf8205e3ab4fa09a131ac4e8c237e3c1da95ce
commit=1c061d1482ac5392adba2014a88d07049c4e1938

case $target in
  release) key="$version $sha256" ;;
  main) key="$commit" ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
# One build at a time: checks may start in parallel.
mkdir -p "$(dirname "$env")"
exec 9>"$env.lock"
flock 9
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
mkdir -p "$env"

if [ "$target" = release ]; then
  curl -fsSL -o "$env/bifrost-http" \
    "https://downloads.getmaxim.ai/bifrost/v$version/linux/amd64/bifrost-http"
  echo "$sha256  $env/bifrost-http" | sha256sum --check --quiet
  chmod +x "$env/bifrost-http"
else
  src="$env/src"
  git init -q "$src"
  git -C "$src" remote add origin https://github.com/maximhq/bifrost.git
  git -C "$src" sparse-checkout init --cone
  git -C "$src" sparse-checkout set core framework plugins transports
  git -C "$src" fetch -q --depth 1 --filter=blob:none origin "$commit"
  git -C "$src" checkout -q FETCH_HEAD
  # The binary embeds the built web interface, which is not under test.
  mkdir -p "$src/transports/bifrost-http/ui"
  echo '<!doctype html>' >"$src/transports/bifrost-http/ui/index.html"
  (cd "$src" && rm -f go.work go.work.sum &&
    go work init ./core ./framework ./transports $(for m in plugins/*/go.mod; do dirname "$m"; done) &&
    CGO_ENABLED=1 go build -tags sqlite_static -o "$env/bifrost-http" ./transports/bifrost-http)
fi
printf %s "$key" >"$env/.ready"
