#!/bin/bash
# End-to-end check of Fleet's own screens (the lists, search, order, pinning, Settings, away from home, the lock, backups,
# and the two-pane window of a computer), without touching this desktop:
#   the real Fleet page in headless Chrome -> Fleet Web -> a Fleet Agent built with the pretend screen.
# test-app-ui.py taps and types what a person would, first sized like a phone, then like a computer's window.
#
# The installed agent is left alone: the test agent has its own key and port, and everything is kept in a
# scratch folder that is removed afterwards.
#
# Needs cargo, python3 and Chrome (CHROME=... if it is not google-chrome-stable).
# SHOTS=folder    also save pictures of the screens there
# AGENT_PORT, WEB_PORT   the two ports used on this computer (defaults 47897 and 47892)
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
E=$(mktemp -d)
AGENT_PORT=${AGENT_PORT:-47897}
WEB_PORT=${WEB_PORT:-47892}
AG=
GW=
trap 'kill $AG $GW 2>/dev/null; sleep 0.3; rm -rf "$E" 2>/dev/null || { sleep 2; rm -rf "$E"; }' EXIT
mkdir -p "$E/cfg" "$E/web" "$E/chrome" "$E/files"
[ -n "$SHOTS" ] && mkdir -p "$SHOTS"

# the version shown under Settings has to be the one the apps are built as
V1=$(grep -o '"version": *"[^"]*"' "$ROOT/src-tauri/tauri.conf.json" | grep -o '[0-9][0-9.]*')
V2=$(grep -o 'version: *"[^"]*"' "$ROOT/dist/config.js" | grep -o '[0-9][0-9.]*')
[ "$V1" = "$V2" ] || { echo "FAIL: dist/config.js says version $V2, src-tauri/tauri.conf.json says $V1"; exit 1; }

cargo build --manifest-path "$ROOT/fleet-agent/Cargo.toml" --features fake-screen --target-dir "$ROOT/fleet-agent/target/fake-screen" 2>&1 | tail -1
cargo build --release --manifest-path "$ROOT/fleet-web/Cargo.toml" 2>&1 | tail -1

# (the test agent is told its Tailscale address, so "Away from home" has one to find whatever this computer runs)
XDG_CONFIG_HOME="$E/cfg" FLEET_AGENT_PORT=$AGENT_PORT FLEET_FAKE_LOG="$E/input.log" FLEET_TAILSCALE_IP=100.101.102.103 \
  "$ROOT/fleet-agent/target/fake-screen/debug/fleet-agent" run 2>"$E/agent.log" &
AG=$!
for _ in $(seq 50); do [ -s "$E/cfg/fleet-agent/key" ] && break; sleep 0.1; done
# Eight machines: two that answer (the test agent, and one whose "is it on" port is Fleet Web's own),
# the others are asked on a port where nothing listens, so they count as off.
python3 - "$E" "$AGENT_PORT" "$WEB_PORT" <<'EOF'
import json, pathlib, sys
e = pathlib.Path(sys.argv[1])
key = (e / 'cfg/fleet-agent/key').read_text().strip()
off = lambda i, name, group='pc', **kw: dict({"id": "m%d" % i, "name": name, "host": "127.0.0.%d" % (40 + i), "kind": "Linux", "group": group, "ssh": True, "sshPort": 22, "user": "sam", "statusPort": 47660 + i}, **kw)
(e / 'web/devices.json').write_text(json.dumps([
    {"id": "pc", "name": "Workshop PC", "host": "127.0.0.1", "kind": "Linux", "group": "pc", "agentPort": int(sys.argv[2]), "agentKey": key},
    {"id": "studio", "name": "Studio PC", "host": "127.0.0.1", "kind": "Windows", "group": "pc", "statusPort": int(sys.argv[3]), "ssh": True, "sshPort": 2222, "user": "sam", "pass": "kept-out-of-plain-backups"},
    off(1, "Laptop", kind="Mac"), off(2, "Garden shed PC", mac="AA:BB:CC:DD:EE:01"), off(3, "Old tower"), off(4, "attic machine"),
    off(5, "Media box", "server"), off(6, "Backup server", "server"),
]))
EOF
FLEET_WEB_DATA="$E/web" FLEET_WEB_WWW="$ROOT/dist" FLEET_WEB_BIND=127.0.0.1:$WEB_PORT "$ROOT/fleet-web/target/release/fleet-web" >"$E/web.log" 2>&1 &
GW=$!
sleep 1

set +e
python3 "$ROOT/packaging/test-app-ui.py" "http://127.0.0.1:$WEB_PORT" "$E/files" "$E/chrome" "$V1" $SHOTS
RC=$?
if [ $RC != 0 ]; then
  echo "--- agent log"; tail -5 "$E/agent.log"
  echo "--- Fleet Web log"; tail -5 "$E/web.log"
fi
exit $RC
