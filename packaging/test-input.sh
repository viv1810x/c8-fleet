#!/bin/bash
# End-to-end check of typing and pointer input, without touching this desktop:
#   the real Fleet page (headless Chrome) -> Fleet Web -> an agent built with the pretend screen.
# The pretend screen (fleet-agent --features fake-screen) shows a moving test pattern and writes every key and
# pointer event it is asked to apply to a file; test-input.py types and clicks in the page and reads that file back.
# Nothing is typed or clicked on this computer, and the installed agent is left alone: the test agent has its
# own key and port, and everything it keeps goes into a scratch folder that is removed afterwards.
#
# Needs cargo, python3, gst-launch-1.0 and Chrome (CHROME=... if it is not google-chrome-stable).
# SLOW=ms         how long the pretend machine takes over every key event (default 15: a busy desktop)
# AGENT_PORT, WEB_PORT   the two ports used on this computer (defaults 47899 and 47890)
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
E=$(mktemp -d)
AGENT_PORT=${AGENT_PORT:-47899}
WEB_PORT=${WEB_PORT:-47890}
AG=
GW=
trap 'kill $AG $GW 2>/dev/null; rm -rf "$E"' EXIT
mkdir -p "$E/cfg" "$E/web" "$E/chrome"

cargo build --manifest-path "$ROOT/fleet-agent/Cargo.toml" --features fake-screen --target-dir "$ROOT/fleet-agent/target/fake-screen" 2>&1 | tail -1
cargo build --release --manifest-path "$ROOT/fleet-web/Cargo.toml" 2>&1 | tail -1

XDG_CONFIG_HOME="$E/cfg" FLEET_AGENT_PORT=$AGENT_PORT FLEET_FAKE_LOG="$E/input.log" FLEET_FAKE_SLOW=${SLOW:-15} \
  "$ROOT/fleet-agent/target/fake-screen/debug/fleet-agent" run 2>"$E/agent.log" &
AG=$!
for _ in $(seq 50); do [ -s "$E/cfg/fleet-agent/key" ] && break; sleep 0.1; done
python3 - "$E" "$AGENT_PORT" <<'EOF'
import json, pathlib, sys
e = pathlib.Path(sys.argv[1])
key = (e / 'cfg/fleet-agent/key').read_text().strip()
(e / 'web/devices.json').write_text(json.dumps([{"id": "test", "name": "Pretend screen", "host": "127.0.0.1", "kind": "Linux", "group": "computer", "agentPort": int(sys.argv[2]), "agentKey": key}]))
EOF
FLEET_WEB_DATA="$E/web" FLEET_WEB_WWW="$ROOT/dist" FLEET_WEB_BIND=127.0.0.1:$WEB_PORT "$ROOT/fleet-web/target/release/fleet-web" >"$E/web.log" 2>&1 &
GW=$!
sleep 1

set +e
python3 "$ROOT/packaging/test-input.py" "http://127.0.0.1:$WEB_PORT" "$E/input.log" "$E/chrome"
RC=$?
if [ $RC != 0 ]; then
  echo "--- agent log"; tail -5 "$E/agent.log"
  echo "--- Fleet Web log"; tail -5 "$E/web.log"
fi
exit $RC
