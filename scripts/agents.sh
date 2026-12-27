#!/usr/bin/env bash
# Opens the results and the agents tab on this computer. Investigations use your Sarvam credits.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release --locked -p dobara-fake -p dobara-site -p dobara-agents
target/release/dobara-site
exec target/release/dobara-agents "$@"
