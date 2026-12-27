#!/usr/bin/env bash
# Builds .envs/litellm-<release|main>/ with pinned versions. main compiles LiteLLM's Rust
# extension, so it needs cargo and takes a while.
set -euo pipefail
exec 1>&2
target=${1:?usage: setup.sh <release|main>}
root=$(cd "$(dirname "$0")/../.." && pwd)
env="$root/.envs/litellm-$target"
version=1.115.1
commit=af0e5fda2e66a4ff370a6217646ecf7d3aa39e63
# Dependencies are resolved as of this date, so rebuilds pick the same versions.
before=2026-12-28T00:00:00Z

case $target in
  release) package="litellm==$version" ;;
  main)
    package="litellm @ git+https://github.com/BerriAI/litellm@$commit"
    # The extension needs a newer compiler than many default toolchains.
    export RUSTUP_TOOLCHAIN=1.101.0
    # A full release build takes longer than setup is allowed. Less optimised code behaves the same.
    export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64 CARGO_PROFILE_RELEASE_OPT_LEVEL=1
    ;;
  *) echo "unknown target: $target"; exit 2 ;;
esac
key="$package $before"
[ -f "$env/.ready" ] && [ "$(cat "$env/.ready")" = "$key" ] && exit 0
rm -rf "$env"
uv venv -q --python 3.12 "$env"
uv pip install -q --compile-bytecode --python "$env/bin/python" --exclude-newer "$before" "$package"
printf %s "$key" >"$env/.ready"
