#!/usr/bin/env bash
# Checks everything before a push. Needs no Sarvam key and makes no paid calls.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
echo "All checks passed."
