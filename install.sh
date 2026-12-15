#!/usr/bin/env bash
# Fleet installer for Linux (x86_64).
#
#   Personal computer (app + Fleet Agent):
#     gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash
#   Server (only Fleet Agent, no desktop libraries needed):
#     gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash -s -- --server
#
# Options: --server  install only Fleet Agent     --version vX.Y.Z  pick a release
#          --uninstall  remove everything this script installed
# The repo is private, so this needs the GitHub CLI logged in (gh auth login),
# or a GITHUB_TOKEN with read access to the repo.
set -euo pipefail

REPO="viv1810x/c8-fleet"
ASSET="fleet-linux-x86_64.tar.gz"
MODE=full; VERSION=""; UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --server) MODE=server ;;
    --version) VERSION="${2:?--version needs a value}"; shift ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n '2,12p' "$0" 2>/dev/null || true; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '\033[1m%s\033[0m\n' "$*"; }
die() { printf '\033[31m%s\033[0m\n' "$*" >&2; exit 1; }

if [ "$(id -u)" = 0 ]; then BIN=/usr/local/bin; APPS=/usr/share/applications; ICONS=/usr/share/icons/hicolor/512x512/apps
else BIN="$HOME/.local/bin"; APPS="$HOME/.local/share/applications"; ICONS="$HOME/.local/share/icons/hicolor/512x512/apps"; fi

if [ "$UNINSTALL" = 1 ]; then
  [ "$(id -u)" = 0 ] || { command -v systemctl >/dev/null 2>&1 && "$BIN/fleet-agent" uninstall-service 2>/dev/null || true; }
  rm -f "$BIN/fleet" "$BIN/fleet-qr" "$BIN/fleet-agent" "$APPS/fleet.desktop" "$ICONS/fleet.png"
  say "Fleet removed. Your saved machines are kept in ~/.local/share/com.c8.fleet"
  exit 0
fi

[ "$(uname -s)" = Linux ] || die "This installer is for Linux."
case "$(uname -m)" in x86_64|amd64) ;; *) die "Only x86_64 builds are published (this is $(uname -m))." ;; esac

TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT

WAS=""; [ -x "$BIN/fleet-agent" ] && WAS="$("$BIN/fleet-agent" --version 2>/dev/null | awk '{print $2}')"
if [ -n "${FLEET_LOCAL_DIR:-}" ]; then
  say "Using the local files in $FLEET_LOCAL_DIR"; cp "$FLEET_LOCAL_DIR/$ASSET" "$FLEET_LOCAL_DIR/SHA256SUMS" "$TMP/"
else
say "Downloading Fleet ${VERSION:-(latest)}…"
fi
if [ -n "${FLEET_LOCAL_DIR:-}" ]; then :
elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  gh release download ${VERSION:+"$VERSION"} -R "$REPO" -p "$ASSET" -p SHA256SUMS -D "$TMP" >/dev/null
elif [ -n "${GITHUB_TOKEN:-}" ] && command -v curl >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
  API="https://api.github.com/repos/$REPO/releases/${VERSION:+tags/$VERSION}"; [ -n "$VERSION" ] || API="https://api.github.com/repos/$REPO/releases/latest"
  curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/vnd.github+json" "$API" -o "$TMP/release.json"
  for name in "$ASSET" SHA256SUMS; do
    url="$(python3 -I -c 'import json,sys; r=json.load(open(sys.argv[1])); print(next(a["url"] for a in r["assets"] if a["name"]==sys.argv[2]))' "$TMP/release.json" "$name")"
    curl -fsSL -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/octet-stream" "$url" -o "$TMP/$name"
  done
else
  die "I can't reach the private repo. Install the GitHub CLI and run 'gh auth login' (or set GITHUB_TOKEN), then try again."
fi

( cd "$TMP" && grep " $ASSET\$" SHA256SUMS | sha256sum -c - >/dev/null ) || die "Checksum does not match. Download aborted."
tar -xzf "$TMP/$ASSET" -C "$TMP"
D="$TMP/fleet-linux-x86_64"
mkdir -p "$BIN"

install -m 755 "$D/fleet-agent" "$BIN/fleet-agent"
ln -sf fleet-agent "$BIN/fleet-qr"
if [ "$MODE" = full ]; then
  mkdir -p "$APPS" "$ICONS"
  install -m 755 "$D/fleet" "$BIN/fleet"
  install -m 644 "$D/icon.png" "$ICONS/fleet.png"
  sed "s|@BIN@|$BIN/fleet|" "$D/fleet.desktop" > "$APPS/fleet.desktop"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1 || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$(dirname "$(dirname "$(dirname "$ICONS")")")" >/dev/null 2>&1 || true # so the menu and dock show the new icon
  missing="$(ldd "$BIN/fleet" 2>/dev/null | awk '/not found/ {print $1}' | tr '\n' ' ')"
  if [ -n "$missing" ]; then
    . /etc/os-release 2>/dev/null || true
    case " ${ID:-} ${ID_LIKE:-} " in
      *arch*)   pkg="sudo pacman -S --needed webkit2gtk-4.1 gtk3" ;;
      *debian*|*ubuntu*) pkg="sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0" ;;
      *fedora*|*rhel*)   pkg="sudo dnf install webkit2gtk4.1 gtk3" ;;
      *) pkg="install WebKitGTK 4.1 and GTK 3 with your package manager" ;;
    esac
    printf '\033[33mFleet needs a few libraries first (missing: %s)\n  %s\033[0m\n' "$missing" "$pkg"
  fi
fi

case ":$PATH:" in *":$BIN:"*) ;; *) echo "Add $BIN to your PATH:  echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.bashrc" ;; esac
AGENT_ON=0
if [ "$(id -u)" != 0 ] && command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  if "$BIN/fleet-agent" install-service; then AGENT_ON=1; fi
fi
NOW="$("$BIN/fleet-agent" --version 2>/dev/null | awk '{print $2}')"
if [ -n "$WAS" ] && [ "$WAS" != "$NOW" ]; then say "Updated Fleet Agent $WAS -> $NOW."
elif [ -n "$WAS" ]; then say "Reinstalled Fleet Agent $NOW."
else say "Installed Fleet Agent $NOW."; fi
if [ "$MODE" = full ]; then echo "  Start the app:        fleet   (or find Fleet in your app menu)"; fi
if [ "$AGENT_ON" = 1 ]; then
  echo "  Fleet Agent service: installed and running (fleet-agent.service, starts at login)."
  echo "    Status:  systemctl --user status fleet-agent      Remove:  fleet-agent uninstall-service"
  echo "    It gives Fleet the screen, power, sound, files and more on this machine."
else
  echo "  Start Fleet Agent:    fleet-agent run   (or: fleet-agent install-service to run it at login)"
fi
echo "  Add this machine:     fleet-qr   (then scan the code with Fleet on your phone)"
