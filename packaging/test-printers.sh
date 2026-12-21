#!/bin/bash
# Tests Fleet's printer support against pretend printers (no printer needed).
# Needs: cargo, python3. With ffmpeg the pretend cameras are tested too.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== unit tests"
cargo test --quiet --manifest-path fleet-printers/Cargo.toml

echo "== building the command-line helper"
cargo build --quiet --release --manifest-path fleet-printers/Cargo.toml --example printer

echo "== every request, against four pretend printers"
SCRATCH=$(mktemp -d)
trap 'rm -rf "$SCRATCH"' EXIT
python3 packaging/test-printers.py fleet-printers/target/release/examples/printer "$SCRATCH"
