#!/usr/bin/env bash
# Fleet installer for Linux (x86_64) and, for Fleet Agent, Mac.
#
#   Personal computer (the app + Fleet Agent):
#     curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash
#   Server (only Fleet Agent: one small static program, no desktop needed):
#     curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --server
#   Fleet in a browser, hosted on this machine (Fleet Web + Fleet Agent):
#     curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --web
#
#   Mac (Fleet Agent, so the Mac can be controlled; the app itself is the .dmg on the releases page):
#     curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash
#
# Options: --server  install only Fleet Agent     --web  also install Fleet Web as a service
#          --version vX.Y.Z  pick a release       --uninstall  remove everything this script installed
# Nothing needs root. Every download is checked against the release's SHA256SUMS before it is installed.
set -euo pipefail

REPO="viv1810x/c8-fleet"
ASSET="fleet-linux-x86_64.tar.gz"
WEB_ASSET="fleet-web-linux-x86_64.tar.gz"
MODE=full; VERSION=""; UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --server) MODE=server ;;
    --web) MODE=web ;;
    --version) VERSION="${2:?--version needs a value}"; shift ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n '2,16p' "$0" 2>/dev/null || true; exit 0 ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '\033[1m%s\033[0m\n' "$*"; }
die() { printf '\033[31m%s\033[0m\n' "$*" >&2; exit 1; }

if [ "$(id -u)" = 0 ]; then BIN=/usr/local/bin; APPS=/usr/share/applications; ICONS=/usr/share/icons/hicolor/512x512/apps; WEBDIR=/opt/fleet-web
else BIN="$HOME/.local/bin"; APPS="$HOME/.local/share/applications"; ICONS="$HOME/.local/share/icons/hicolor/512x512/apps"; WEBDIR="$HOME/.local/share/fleet-web"; fi
UNITS="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
user_systemd() { [ "$(id -u)" != 0 ] && command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; }

if [ "$UNINSTALL" = 1 ]; then
  if [ "$(uname -s)" = Darwin ]; then "$BIN/fleet-agent" uninstall-service 2>/dev/null || true; fi
  if user_systemd; then
    "$BIN/fleet-agent" uninstall-service 2>/dev/null || true
    systemctl --user disable --now fleet-web 2>/dev/null || true
    rm -f "$UNITS/fleet-web.service"; systemctl --user daemon-reload 2>/dev/null || true
  fi
  rm -f "$BIN/fleet" "$BIN/fleet-qr" "$BIN/fleet-agent" "$APPS/fleet.desktop" "$ICONS/fleet.png"
  rm -rf "$WEBDIR/fleet-web" "$WEBDIR/www"
  say "Fleet removed."
  echo "  Kept: your saved machines in ~/.local/share/com.c8.fleet, the agent key in ~/.config/fleet-agent"
  [ -d "$WEBDIR/data" ] && echo "        and Fleet Web's data in $WEBDIR/data"
  echo "  Delete those folders too if you want nothing left."
  exit 0
fi

TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
if [ -n "$VERSION" ]; then BASE="https://github.com/$REPO/releases/download/$VERSION"; else BASE="https://github.com/$REPO/releases/latest/download"; fi

fetch() { # fetch <url> <file>
  if command -v curl >/dev/null 2>&1; then curl -fsSL --retry 2 "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then wget -q "$1" -O "$2"
  else die "Install curl or wget first."; fi
}

# ---- Mac: Fleet Agent only (one program for Apple and Intel chips) ----
if [ "$(uname -s)" = Darwin ]; then
  [ "$MODE" = web ] && die "Fleet Web is for Linux servers. On a Mac this script installs Fleet Agent; the Fleet app is the .dmg on the releases page."
  M=fleet-agent-macos.tar.gz
  if [ -n "${FLEET_LOCAL_DIR:-}" ]; then cp "$FLEET_LOCAL_DIR/$M" "$FLEET_LOCAL_DIR/$M.sha256" "$TMP/"
  else
    say "Downloading Fleet Agent ${VERSION:-(latest)}…"
    for f in "$M" "$M.sha256"; do fetch "$BASE/$f" "$TMP/$f" || die "Could not download $f from $BASE"; done
  fi
  ( cd "$TMP" && shasum -a 256 -c "$M.sha256" >/dev/null 2>&1 ) || die "The checksum of $M does not match. Nothing was installed."
  tar -xzf "$TMP/$M" -C "$TMP"
  mkdir -p "$BIN"
  install -m 755 "$TMP/fleet-agent-macos/fleet-agent" "$BIN/fleet-agent"
  ln -sf fleet-agent "$BIN/fleet-qr"
  say "Installed Fleet Agent $("$BIN/fleet-agent" --version 2>/dev/null | awk '{print $2}')."
  "$BIN/fleet-agent" install-service || echo "  Start it yourself with:  $BIN/fleet-agent run"
  case ":$PATH:" in *":$BIN:"*) ;; *) echo "  Add $BIN to your PATH:  echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.zshrc" ;; esac
  echo "  Add this Mac to Fleet:  $BIN/fleet-qr   (scan the code with Fleet on your phone; add --link for a link to paste)"
  echo "  The first time you open its screen, allow fleet-agent under Screen Recording and Accessibility in System Settings."
  exit 0
fi

[ "$(uname -s)" = Linux ] || die "This installer is for Linux and Mac. On Windows, download the Fleet app from the releases page; for Fleet Agent on Windows use install.ps1 (see the README)."
case "$(uname -m)" in x86_64|amd64) ;; *) die "Only x86_64 builds are published (this is $(uname -m)). You can build Fleet from source instead." ;; esac

WANT="$ASSET"; [ "$MODE" = web ] && WANT="$ASSET $WEB_ASSET"

WAS=""; [ -x "$BIN/fleet-agent" ] && WAS="$("$BIN/fleet-agent" --version 2>/dev/null | awk '{print $2}')"
if [ -n "${FLEET_LOCAL_DIR:-}" ]; then
  say "Using the local files in $FLEET_LOCAL_DIR"
  for f in $WANT SHA256SUMS; do cp "$FLEET_LOCAL_DIR/$f" "$TMP/"; done
else
  say "Downloading Fleet ${VERSION:-(latest)}…"
  for f in $WANT SHA256SUMS; do fetch "$BASE/$f" "$TMP/$f" || die "Could not download $f from $BASE"; done
fi

for f in $WANT; do
  ( cd "$TMP" && grep " $f\$" SHA256SUMS | sha256sum -c - >/dev/null 2>&1 ) || die "The checksum of $f does not match. Nothing was installed."
done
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

WEB_ON=0
if [ "$MODE" = web ]; then
  tar -xzf "$TMP/$WEB_ASSET" -C "$TMP"
  W="$TMP/fleet-web-linux-x86_64"
  mkdir -p "$WEBDIR/data"; chmod 700 "$WEBDIR/data"
  rm -rf "$WEBDIR/www.new"; cp -r "$W/www" "$WEBDIR/www.new"
  install -m 755 "$W/fleet-web" "$WEBDIR/fleet-web.new"; mv -f "$WEBDIR/fleet-web.new" "$WEBDIR/fleet-web"
  rm -rf "$WEBDIR/www"; mv "$WEBDIR/www.new" "$WEBDIR/www"
  if user_systemd; then
    mkdir -p "$UNITS"
    # an existing service file is left alone, so your own address or port survives an update
    if [ ! -f "$UNITS/fleet-web.service" ]; then
      cat > "$UNITS/fleet-web.service" <<EOF
[Unit]
Description=Fleet Web (Fleet in a browser)
After=network-online.target

[Service]
Environment=FLEET_WEB_WWW=$WEBDIR/www
Environment=FLEET_WEB_DATA=$WEBDIR/data
Environment=FLEET_WEB_BIND=0.0.0.0:47810
ExecStart=$WEBDIR/fleet-web
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
EOF
    fi
    systemctl --user daemon-reload && systemctl --user enable --now fleet-web >/dev/null 2>&1 && systemctl --user restart fleet-web && WEB_ON=1
    loginctl enable-linger >/dev/null 2>&1 || true
  fi
fi

case ":$PATH:" in *":$BIN:"*) ;; *) echo "Add $BIN to your PATH:  echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.bashrc" ;; esac
AGENT_ON=0
if user_systemd; then
  if "$BIN/fleet-agent" install-service; then AGENT_ON=1; fi
fi
NOW="$("$BIN/fleet-agent" --version 2>/dev/null | awk '{print $2}')"
if [ -n "$WAS" ] && [ "$WAS" != "$NOW" ]; then say "Updated Fleet $WAS -> $NOW."
elif [ -n "$WAS" ]; then say "Reinstalled Fleet $NOW."
else say "Installed Fleet $NOW."; fi
if [ "$MODE" = full ]; then echo "  Start the app:        fleet   (or find Fleet in your app menu)"; fi
if [ "$AGENT_ON" = 1 ]; then
  echo "  Fleet Agent service: installed and running (fleet-agent.service, starts at login)."
  echo "    Status:  systemctl --user status fleet-agent      Remove:  fleet-agent uninstall-service"
  echo "    It gives Fleet the screen, power, sound, files and more on this machine."
else
  echo "  Start Fleet Agent:    fleet-agent run   (or: fleet-agent install-service to run it at login)"
fi
if [ "$MODE" = web ]; then
  if [ "$WEB_ON" = 1 ]; then
    IP="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<NF;i++) if($i=="src") print $(i+1)}' | head -1)"
    echo "  Fleet Web is running:  http://${IP:-this-machine}:47810"
    echo "    Open it NOW and choose a password: the first visitor sets it."
    echo "    Away from home, open it over Tailscale (http://<tailscale-address>:47810, or 'tailscale serve' for HTTPS)."
  else
    echo "  Start Fleet Web:      FLEET_WEB_WWW=$WEBDIR/www FLEET_WEB_DATA=$WEBDIR/data $WEBDIR/fleet-web"
  fi
fi
echo "  Add this machine:     fleet-qr   (scan the code with Fleet on your phone; fleet-qr --link for a link to paste)"
