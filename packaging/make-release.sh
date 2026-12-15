#!/usr/bin/env bash
# Builds the Linux tarball + checksums for a GitHub release, from the repo root.
#   packaging/make-release.sh [output-dir]
# Expects the release builds to exist already:
#   cargo tauri build --no-bundle                         -> src-tauri/target/release/fleet
#   cargo build --release --manifest-path fleet-qr/Cargo.toml --target x86_64-unknown-linux-musl
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/dist-release}"
FLEET="${FLEET_BIN:-$ROOT/src-tauri/target/release/fleet}"
QR="$ROOT/fleet-qr/target/x86_64-unknown-linux-musl/release/fleet-qr"
mkdir -p "$OUT"; S="$(mktemp -d)"; trap 'rm -rf "$S"' EXIT
mkdir "$S/fleet-linux-x86_64"
cp "$FLEET" "$S/fleet-linux-x86_64/fleet"
cp "$QR" "$S/fleet-linux-x86_64/fleet-qr"
cp "$ROOT/packaging/fleet.desktop" "$S/fleet-linux-x86_64/"
cp "$ROOT/src-tauri/icons/icon.png" "$S/fleet-linux-x86_64/icon.png"
tar -C "$S" -czf "$OUT/fleet-linux-x86_64.tar.gz" fleet-linux-x86_64
cp "$ROOT/install.sh" "$OUT/install.sh"
( cd "$OUT" && sha256sum fleet-linux-x86_64.tar.gz > SHA256SUMS )
ls -la "$OUT"
