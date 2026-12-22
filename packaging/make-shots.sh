#!/bin/bash
# Makes the pictures for the website and the store listing from Fleet's real screens, with made-up machines:
#   the real Fleet page in headless Chrome -> Fleet Web -> a Fleet Agent and pretend printers on this computer.
# Nothing of the computer it runs on gets into the pictures: the machines' names and numbers are invented.
# Usage: packaging/make-shots.sh <folder for the pictures>
# (Uses the same ports as test-printer-ui.sh, so run one at a time.)
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:?say where the pictures go: packaging/make-shots.sh <folder>}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
E=$(mktemp -d)
AGENT_PORT=${AGENT_PORT:-47896}
WEB_PORT=${WEB_PORT:-47893}
SIM=
AG=
GW=
trap 'kill $SIM $AG $GW 2>/dev/null; sleep 0.5; rm -rf "$E" 2>/dev/null || { sleep 2; rm -rf "$E"; }' EXIT
mkdir -p "$E/cfg" "$E/web" "$E/chrome"

cargo build --manifest-path "$ROOT/fleet-agent/Cargo.toml" --features fake-screen --target-dir "$ROOT/fleet-agent/target/fake-screen" 2>&1 | tail -1
cargo build --release --manifest-path "$ROOT/fleet-web/Cargo.toml" 2>&1 | tail -1

python3 "$ROOT/packaging/printer-sim.py" --spread --moonraker 47125 --octoprint 45000 --prusalink 48080 --sdcp 3030 --bambu 48883 --bambu-ssdp 42021 --creality 49999 --control 47999 \
  --duration 5400 >"$E/sim.log" 2>&1 &
SIM=$!
for _ in $(seq 50); do grep -q ready "$E/sim.log" && break; sleep 0.2; done
grep -q ready "$E/sim.log" || { echo "the pretend printers did not start:"; cat "$E/sim.log"; exit 1; }
HERE=127.0.0.1:47125,127.0.0.2:45000,127.0.0.3:48080,127.0.0.4:3030,127.0.0.6:48883,127.0.0.7:49999
export FLEET_PRINTER_SSDP=127.0.0.1:42021
XDG_CONFIG_HOME="$E/cfg" FLEET_AGENT_PORT=$AGENT_PORT FLEET_FAKE_LOG="$E/input.log" FLEET_PRINTER_SCAN=$HERE FLEET_TAILSCALE_IP=100.101.102.103 \
  "$ROOT/fleet-agent/target/fake-screen/debug/fleet-agent" run 2>"$E/agent.log" &
AG=$!
for _ in $(seq 50); do [ -s "$E/cfg/fleet-agent/key" ] && break; sleep 0.1; done
# The made-up machines. Those that are "on" answer on a port of this computer; the others on one where nothing listens.
python3 - "$E" "$AGENT_PORT" "$WEB_PORT" <<'EOF'
import json, pathlib, sys
e = pathlib.Path(sys.argv[1])
key = (e / 'cfg/fleet-agent/key').read_text().strip()
agent, web = int(sys.argv[2]), int(sys.argv[3])
on = lambda i, name, kind, group='pc', **kw: dict({"id": "m%d" % i, "name": name, "host": "127.0.0.%d" % (20 + i), "kind": kind, "group": group, "ssh": True, "sshPort": 22, "user": "sam", "statusPort": web, "tsHost": "100.101.102.%d" % (110 + i)}, **kw)
(e / 'web/devices.json').write_text(json.dumps([
    {"id": "pc", "name": "Workshop PC", "host": "127.0.0.1", "kind": "Linux", "group": "pc", "agentPort": agent, "agentKey": key, "tsHost": "100.101.102.103"},
    {"id": "studio", "name": "Studio Mac", "host": "127.0.0.1", "kind": "Mac", "group": "pc", "agentPort": agent, "agentKey": key, "tsHost": "100.101.102.104"},
    on(1, "Office laptop", "Windows", host="127.0.0.1"),
    on(2, "Living-room PC", "Windows", statusPort=47661, mac="AA:BB:CC:DD:EE:01"),
    on(3, "Kids' computer", "Windows", statusPort=47662, tsHost=""),
    on(4, "Home server", "Linux", "server", host="127.0.0.1"),
    on(5, "Media box", "Linux", "server", host="127.0.0.1"),
    on(6, "Backup server", "Linux", "server", statusPort=47663, tsHost=""),
]))
EOF
FLEET_PRINTER_SCAN=$HERE FLEET_WEB_DATA="$E/web" FLEET_WEB_WWW="$ROOT/dist" FLEET_WEB_BIND=127.0.0.1:$WEB_PORT "$ROOT/fleet-web/target/release/fleet-web" >"$E/web.log" 2>&1 &
GW=$!
sleep 1
set +e
python3 "$ROOT/packaging/make-shots.py" "http://127.0.0.1:$WEB_PORT" http://127.0.0.1:47999 "$E/chrome" "$OUT"
RC=$?
if [ $RC != 0 ]; then
  echo "--- agent log"; tail -5 "$E/agent.log"
  echo "--- Fleet Web log"; tail -5 "$E/web.log"
  echo "--- pretend printers"; tail -5 "$E/sim.log"
fi
exit $RC
