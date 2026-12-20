# Fleet Web

Fleet in a browser (iPhone, tablet, any computer). `fleet-web` serves the Fleet screens and carries their commands
to your machines over Fleet Agent, so the browser needs nothing installed. You host it yourself, on a machine that
is always on. It is one static program plus a folder of pages.

## Install

```
curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --web
```

That installs it to `~/.local/share/fleet-web`, starts it as a user service (`fleet-web.service`) and prints its
address, `http://<this-machine>:47810`.

- **Open it straight away and choose a password.** The first visitor sets it. Every page and the connection behind
  it need it afterwards. Eight wrong passwords in a row lock sign-in for five minutes.
- Add machines with **Add**, then paste the link that `fleet-qr --link` prints on each machine.
- Fleet Web reaches a machine at its home address first and then at its Tailscale address, so the server it runs on
  needs to be on the same network as your machines, or on your tailnet.

## Reaching it away from home

Use Tailscale. With Tailscale on the server and on your phone or laptop, open `http://<tailscale-address>:47810`.
Tailscale encrypts that connection. For HTTPS and a proper home-screen app on iPhone:

```
sudo tailscale serve --bg --https=443 http://127.0.0.1:47810
```

Then open the `https://<machine>.<tailnet>.ts.net` address it prints. On iPhone: Share, then Add to Home Screen.
Do not put Fleet Web on the open internet.

## Settings

Set in the service file (`~/.config/systemd/user/fleet-web.service`), then `systemctl --user restart fleet-web`:

| Variable | Default | Meaning |
| --- | --- | --- |
| `FLEET_WEB_BIND` | `0.0.0.0:47810` | Address and port to listen on (`127.0.0.1:47810` if only `tailscale serve` should reach it) |
| `FLEET_WEB_DATA` | `~/.local/share/fleet-web/data` | Password hash, sessions and the machine list |
| `FLEET_WEB_WWW` | `./www` | The pages (the repo's `dist/` folder) |

The data folder holds your saved machines, including SSH passwords and agent keys you chose to save. Only the
account that runs Fleet Web can read it. Forgot the password? Delete `auth.json` and `sessions.txt` in the data
folder and restart; the next visit asks for a new one.

Not in the web version: pairing a phone with a computer and phone notifications, which need the phone app.

## Run from source

```
cargo build --release          # in this folder
FLEET_WEB_WWW=../dist FLEET_WEB_DATA=~/fleet-web-data ./target/release/fleet-web
```
