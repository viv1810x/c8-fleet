#!/bin/bash
# End-to-end check of the printer screens, without a printer and without touching this desktop:
#   the real Fleet page (headless Chrome, sized like a phone) -> Fleet Web -> six pretend printers,
#   and "through a computer at home": -> Fleet Web -> a Fleet Agent -> one more pretend printer that
#   Fleet Web itself is kept from reaching (as a phone away from home would be).
# test-printer-ui.py finds and adds the printers by tapping what the page shows, sends a file and prints it,
# follows the progress, the model picture and the camera, pauses, cancels, deletes, changes settings.
#
# The pretend printers (printer-sim.py --spread) each sit on their own loopback address, as on a network.
# The installed agent is left alone: the test agent has its own key and port (and the pretend screen),
# and everything is kept in a scratch folder that is removed afterwards.
#
# Needs cargo, python3, ffmpeg (the pretend cameras) and Chrome (CHROME=... if it is not google-chrome-stable).
# SHOTS=folder    also save pictures of the screens there
# AGENT_PORT, WEB_PORT   the two ports used on this computer (defaults 47898 and 47891)
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
E=$(mktemp -d)
AGENT_PORT=${AGENT_PORT:-47898}
WEB_PORT=${WEB_PORT:-47891}
SIM=
SIM2=
AG=
GW=
trap 'kill $SIM $SIM2 $AG $GW 2>/dev/null; sleep 0.5; rm -rf "$E" 2>/dev/null || { sleep 2; rm -rf "$E"; }' EXIT
mkdir -p "$E/cfg" "$E/web" "$E/chrome" "$E/samples"
[ -n "$SHOTS" ] && mkdir -p "$SHOTS"

cargo build --manifest-path "$ROOT/fleet-agent/Cargo.toml" --features fake-screen --target-dir "$ROOT/fleet-agent/target/fake-screen" 2>&1 | tail -1
cargo build --release --manifest-path "$ROOT/fleet-web/Cargo.toml" 2>&1 | tail -1

python3 "$ROOT/packaging/printer-sim.py" --spread --moonraker 47125 --octoprint 45000 --prusalink 48080 --sdcp 3030 --bambu 48883 --bambu-ssdp 42021 --creality 49999 --control 47999 \
  --duration 600 --samples "$E/samples" >"$E/sim.log" 2>&1 &
SIM=$!
# one more, "somewhere else": only the computer there (the test agent) can reach it, Fleet Web cannot
python3 "$ROOT/packaging/printer-sim.py" --host 127.0.0.5 --name cabin-printer --moonraker 47126 --control 47998 --duration 600 >"$E/sim2.log" 2>&1 &
SIM2=$!
for _ in $(seq 50); do grep -q ready "$E/sim.log" && grep -q ready "$E/sim2.log" && break; sleep 0.2; done
grep -q ready "$E/sim.log" && grep -q ready "$E/sim2.log" || { echo "the pretend printers did not start:"; cat "$E/sim.log" "$E/sim2.log"; exit 1; }

# where "looking for printers" looks, in place of the network this computer is on
HERE=127.0.0.1:47125,127.0.0.2:45000,127.0.0.3:48080,127.0.0.4:3030,127.0.0.6:48883,127.0.0.7:49999
# (and where the announcements of the pretend Bambu Lab printer are listened for, in place of the network)
export FLEET_PRINTER_SSDP=127.0.0.1:42021

XDG_CONFIG_HOME="$E/cfg" FLEET_AGENT_PORT=$AGENT_PORT FLEET_FAKE_LOG="$E/input.log" FLEET_PRINTER_SCAN=$HERE,127.0.0.5:47126 \
  "$ROOT/fleet-agent/target/fake-screen/debug/fleet-agent" run 2>"$E/agent.log" &
AG=$!
for _ in $(seq 50); do [ -s "$E/cfg/fleet-agent/key" ] && break; sleep 0.1; done
python3 - "$E" "$AGENT_PORT" <<'EOF'
import json, pathlib, sys
e = pathlib.Path(sys.argv[1])
key = (e / 'cfg/fleet-agent/key').read_text().strip()
(e / 'web/devices.json').write_text(json.dumps([{"id": "pc", "name": "Workshop PC", "host": "127.0.0.1", "kind": "Linux", "group": "pc", "agentPort": int(sys.argv[2]), "agentKey": key}]))
EOF
FLEET_PRINTER_SCAN=$HERE FLEET_PRINTER_BLOCK=127.0.0.5 \
  FLEET_WEB_DATA="$E/web" FLEET_WEB_WWW="$ROOT/dist" FLEET_WEB_BIND=127.0.0.1:$WEB_PORT "$ROOT/fleet-web/target/release/fleet-web" >"$E/web.log" 2>&1 &
GW=$!
sleep 1

set +e
python3 "$ROOT/packaging/test-printer-ui.py" "http://127.0.0.1:$WEB_PORT" http://127.0.0.1:47999 http://127.0.0.1:47998 "$E/samples" "$E/chrome" $SHOTS
RC=$?
if [ $RC != 0 ]; then
  echo "--- agent log"; tail -5 "$E/agent.log"
  echo "--- Fleet Web log"; tail -5 "$E/web.log"
  echo "--- pretend printers"; tail -5 "$E/sim.log"
fi
exit $RC
