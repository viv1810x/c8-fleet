#!/usr/bin/env bash
# Fleet relay installer: the headless server program that gives Fleet users remote access with no setup.
#
#   gh release download -R viv1810x/c8-fleet -p install-relay.sh -O - | bash
#
# Installs `fleet-relay` and starts it as a systemd user service on 127.0.0.1:47900. Then put it on the internet with
# a Cloudflare Tunnel:  fleet-relay tunnel install-cloudflared && fleet-relay tunnel set relay.example.com
# Options: --version vX.Y.Z   --uninstall      (FLEET_LOCAL_DIR=<folder> installs from local files, for testing)
set -euo pipefail
REPO="viv1810x/c8-fleet"; ASSET="fleet-relay-linux-x86_64.tar.gz"; VERSION=""; UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?--version needs a value}"; shift ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n '2,8p' "$0" 2>/dev/null || true; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
say() { printf '\033[1m%s\033[0m\n' "$*"; }
die() { printf '\033[31m%s\033[0m\n' "$*" >&2; exit 1; }
BIN="$HOME/.local/bin"
if [ "$UNINSTALL" = 1 ]; then
  [ -x "$BIN/fleet-relay" ] && "$BIN/fleet-relay" uninstall-service || true
  rm -f "$BIN/fleet-relay"; say "Fleet relay removed."; exit 0
fi
[ "$(uname -s)" = Linux ] || die "This installer is for Linux."
case "$(uname -m)" in x86_64|amd64) ;; *) die "Only x86_64 builds are published (this is $(uname -m))." ;; esac
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
WAS=""; [ -x "$BIN/fleet-relay" ] && WAS="$("$BIN/fleet-relay" --version 2>/dev/null | awk '{print $2}')"
if [ -n "${FLEET_LOCAL_DIR:-}" ]; then
  cp "$FLEET_LOCAL_DIR/$ASSET" "$FLEET_LOCAL_DIR/SHA256SUMS" "$TMP/"
elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  say "Downloading Fleet relay ${VERSION:-(latest)}…"
  gh release download ${VERSION:+"$VERSION"} -R "$REPO" -p "$ASSET" -p SHA256SUMS -D "$TMP" >/dev/null
else
  die "Install the GitHub CLI and run 'gh auth login' first (the repo is private), then try again."
fi
( cd "$TMP" && grep " $ASSET\$" SHA256SUMS | sha256sum -c - >/dev/null ) || die "Checksum does not match. Download aborted."
tar -xzf "$TMP/$ASSET" -C "$TMP"
mkdir -p "$BIN"; install -m 755 "$TMP/fleet-relay-linux-x86_64/fleet-relay" "$BIN/fleet-relay"
NOW="$("$BIN/fleet-relay" --version | awk '{print $2}')"
if [ -n "$WAS" ] && [ "$WAS" != "$NOW" ]; then say "Updated Fleet relay $WAS -> $NOW."; elif [ -n "$WAS" ]; then say "Reinstalled Fleet relay $NOW."; else say "Installed Fleet relay $NOW."; fi
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  "$BIN/fleet-relay" install-service
else
  echo "No systemd here. Start it with: fleet-relay run"
fi
case ":$PATH:" in *":$BIN:"*) ;; *) echo "Add $BIN to your PATH:  echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.bashrc" ;; esac
