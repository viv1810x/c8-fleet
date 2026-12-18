# Fleet Web

Fleet in a browser (phone, iPhone, any computer). `fleet-web` serves the Fleet screens and carries their commands
to your computers over Fleet Agent, so the browser needs nothing installed.

```
cargo build --release          # in this folder
FLEET_WEB_WWW=../dist FLEET_WEB_DATA=~/fleet-web-data FLEET_WEB_BIND=0.0.0.0:47810 ./target/release/fleet-web
```

- First visit asks you to choose a password. Every page and the WebSocket need it.
- Add computers with Add, then "Paste a link": run `fleet-qr --link` on each computer and paste what it prints.
- On iPhone: Share, then Add to Home Screen. Serve it over HTTPS (for example `tailscale serve`) for the best result.
- Not in the web version: phone pairing and notifications, which need the phone app.
- The saved computers (including SSH passwords and agent keys) live in `FLEET_WEB_DATA/devices.json` (mode 600). Keep it private.
