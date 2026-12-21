#!/usr/bin/env bash
# Builds the Linux downloads + checksums for a GitHub release, from the repo root.
#   packaging/make-release.sh [output-dir]
# Expects the release builds to exist already:
#   cargo tauri build --no-bundle                                                     -> src-tauri/target/release/fleet
#   CC_x86_64_unknown_linux_musl=gcc cargo build --release --manifest-path fleet-agent/Cargo.toml --target x86_64-unknown-linux-musl
#   CC_x86_64_unknown_linux_musl=gcc cargo build --release --manifest-path fleet-web/Cargo.toml --target x86_64-unknown-linux-musl
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/dist-release}"
FLEET="${FLEET_BIN:-$ROOT/src-tauri/target/release/fleet}"
AGENT="$ROOT/fleet-agent/target/x86_64-unknown-linux-musl/release/fleet-agent"
WEB="${FLEET_WEB_BIN:-$ROOT/fleet-web/target/x86_64-unknown-linux-musl/release/fleet-web}"
mkdir -p "$OUT"; S="$(mktemp -d)"; trap 'rm -rf "$S"' EXIT

# the app and the agent
mkdir "$S/fleet-linux-x86_64"
cp "$FLEET" "$S/fleet-linux-x86_64/fleet"
cp "$AGENT" "$S/fleet-linux-x86_64/fleet-agent"
cp "$ROOT/packaging/fleet.desktop" "$S/fleet-linux-x86_64/"
cp "$ROOT/src-tauri/icons/icon.png" "$S/fleet-linux-x86_64/icon.png"
tar -C "$S" -czf "$OUT/fleet-linux-x86_64.tar.gz" fleet-linux-x86_64

# Fleet Web: the server program and the pages it serves
mkdir "$S/fleet-web-linux-x86_64"
cp "$WEB" "$S/fleet-web-linux-x86_64/fleet-web"
cp -r "$ROOT/dist" "$S/fleet-web-linux-x86_64/www"
tar -C "$S" -czf "$OUT/fleet-web-linux-x86_64.tar.gz" fleet-web-linux-x86_64

cp "$ROOT/install.sh" "$OUT/install.sh"
# install.ps1 (the Windows agent's installer) is attached to the release by the GitHub build
( cd "$OUT" && sha256sum fleet-linux-x86_64.tar.gz fleet-web-linux-x86_64.tar.gz > SHA256SUMS )
ls -la "$OUT"
