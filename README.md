# Fleet

One app for all your computers and servers, on Linux and Android.
See what is online, open an SSH terminal, wake a sleeping PC, and **see and control its screen**,
power, sound, files and more. Also pairs your phones with your computer: their notifications show on the computer, it can play and skip their music, change their volume and make them ring, and computers you add on a phone are sent to the computer app too.

The look is yours to pick: colour themes (Midnight, Violet, Swirl, Ocean, Forest, Sunset, Black, Paper) plus accent colour, corners and spacing.

Machines live in two tabs: **Personal computers** and **Servers**.

## Fleet Agent (the part that runs on each machine)

Fleet Agent is a small program, written for Fleet, that gives the app everything below. There is no VNC and no other
remote-desktop app to install. Traffic is encrypted end to end (Noise protocol, ChaCha20-Poly1305) with a key that
only reaches the phone through the QR code.

| Area | What you can do |
| --- | --- |
| Screen | See the desktop live, move the mouse, click, scroll, type, press keys (Ctrl, Alt, arrows, …) |
| Power | Lock, sleep, restart, shut down (with confirmation) |
| Sound and media | Volume, mute, play/pause/next/previous for the current player |
| Brightness | Screen backlight, on machines that have one |
| Keep awake | Stops sleep and screen blanking until you turn it off |
| System | Processor, memory, disk, temperature, battery, uptime; list and close programs |
| Files | Browse, make folders, delete, and download to the phone (Downloads/Fleet) |

The screen needs a Wayland desktop with PipeWire and GStreamer (`gst-launch-1.0` with the `pipewiresrc` and `jpegenc`
plugins). The desktop asks once whether to allow screen sharing, and remembers the answer.
Everything else works on any Linux with systemd, including servers.

## Install on Linux

The repo is private, so the installer uses the GitHub CLI (`gh auth login` once).

Personal computer (the app plus Fleet Agent):

```
gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash
```

Server (only Fleet Agent, a small static program, no desktop libraries):

```
gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash -s -- --server
```

The installer also starts Fleet Agent as a user service that runs at login (and, with lingering enabled, at boot).
Without systemd, run `fleet-agent run` yourself.

No `gh` on that machine? Use a token instead: `export GITHUB_TOKEN=…` (read access to the repo)
and run the same installer from a copy of `install.sh`.

Start the app with `fleet`. Remove everything with `install.sh --uninstall`.
The app needs WebKitGTK 4.1 and GTK 3; the installer tells you the package command if they are missing.

## Install on Android

Download `fleet-*-android.apk` from the latest release and open it
(allow installs from this source when Android asks). Updates install over the old version.
On Android 17 and later, allow "Nearby devices" when asked, so Fleet can reach machines on your network.

## Reach your machines from anywhere

**Built in, nothing to set up.** Fleet Agent connects out to the Fleet relay, and the app finds it there, so a machine you
paired with the QR code works from outside your home network too, without Tailscale, a VPN or an open port. Everything is
end-to-end encrypted with the pairing key, so the relay only carries ciphertext (details and how to run the relay in
[relay-worker/](relay-worker/README.md)). Fleet always tries the direct connection first (2.5 seconds), then the relay.
A machine reached remotely shows "via relay" and starts the screen at lower quality.

```
fleet-agent relay status          what it uses
fleet-agent relay off             don't use the relay on this machine (it stays reachable on the home network)
fleet-agent relay set <url>       use your own relay instead
```

The relay address is built into each release (`fleet-proto/relay-default.txt`). If this release has none, remote access
stays off until you deploy the relay or use your own tunnel below.

### Run the relay on your own server

`fleet-relay` is the headless server program behind that relay (no UI, one 0.9 MB static binary). Run it on a server
and put it on the internet with a Cloudflare Tunnel, which gives it your own domain and HTTPS with no open ports:

```
gh release download -R viv1810x/c8-fleet -p install-relay.sh -O - | bash    # installs and starts the service
fleet-relay tunnel install-cloudflared                                      # checksum-verified download
fleet-relay tunnel set relay.example.com                                    # paste the tunnel token when asked
curl https://relay.example.com/health                                       # {"ok":true,"agents":0,"sessions":0}
```

In Cloudflare, give the tunnel a public hostname (`relay.example.com`, service type HTTP, URL `localhost:47900`).
Then put `wss://relay.example.com` in `fleet-proto/relay-default.txt` and rebuild so every install uses it, or set it per
machine with `fleet-agent relay set wss://relay.example.com`. It speaks the same protocol as the Cloudflare Worker in
`relay-worker/`, so you can switch between them without a new release. `/health` shows how many machines are online.

### Or use your own Cloudflare Tunnel

If you would rather not use the shared relay, you can use your own Cloudflare Tunnel instead.

On your home network Fleet connects directly. To control a machine from outside it, without Tailscale or any VPN,
use a free Cloudflare Tunnel. Fleet Agent carries its encrypted protocol over a WebSocket through the tunnel, so
Cloudflare only sees ciphertext, and anyone without the pairing key is turned away at the handshake. You need a
Cloudflare account and a domain on it. Set it up once per machine:

1. In Cloudflare **Zero Trust → Networks → Tunnels → Create a tunnel** (type *Cloudflared*). Copy the install
   command it shows (it contains the token).
2. On the tunnel's **Public hostname** tab add `fleet.yourdomain.com` with service type **HTTP** and URL
   `localhost:47802`. (Port 47802 is the agent's tunnel door. It only listens on the machine itself.)
3. On the machine:

   ```
   fleet-agent tunnel install-cloudflared        # downloads cloudflared, checksum verified (skip if you have it)
   fleet-agent tunnel set fleet.yourdomain.com   # then paste the install command or token when asked
   fleet-qr                                      # scan the new code with Fleet
   ```

Fleet tries the direct connection first (2.5 seconds), then the tunnel, so the same entry works at home and away.
A machine reached through the tunnel shows "via tunnel" and starts the screen at lower quality.
Check it with `fleet-agent tunnel status`; remove it with `fleet-agent tunnel off`.
The phone widgets only check the local network, so remote machines show as offline there.

## Home-screen widgets (Android)

Long-press the home screen, choose Widgets, then Fleet:

- **Fleet machines** (4x3): up to five machines with live online/offline status and a **Wake** button for sleeping PCs. Tap a machine to open Fleet, ↻ to refresh.
- **Fleet status** (2x1): "3 / 5 machines online" at a glance.

They refresh every 30 minutes, when you tap ↻, and whenever you leave the app. They follow the phone's light or dark theme.

## Add a machine with a QR code

1. On the machine, open a terminal and run `fleet-qr`.
2. In Fleet on the phone tap **+ → Scan a QR code** and point the camera at the terminal.
3. The details and the Fleet Agent key are filled in. Tap Save. For a terminal, enter the SSH password once.

The code carries the name, address, SSH port and user, MAC address (for Wake-on-LAN), and the Fleet Agent key.
It picks the **Servers** tab on machines without a desktop. No password is ever put in the code.
Already added a machine before? Scan its new code and Fleet pairs the agent with the existing entry.
Options: `fleet-qr --help` (for example `--host <tailscale-ip>` to add a machine you reach over Tailscale).
`fleet-agent reset-key` makes a new key and cuts off every phone that had the old one.

## Pair phone and computer

Open Fleet on the computer, tap ⇄, and scan the QR code from the phone (⇄ → Scan QR code, or the Scan option under +).

## Commands

```
fleet-agent run               run in the foreground
fleet-agent install-service   install and start it as a systemd user service
fleet-agent uninstall-service stop and remove it
fleet-agent qr                show the QR code (same as fleet-qr)
fleet-agent reset-key         create a new pairing key
fleet-agent relay ...         remote access through the Fleet relay: status | on | off | set <url> | reset
fleet-agent tunnel ...        your own Cloudflare Tunnel: set <hostname> <token> | status | off | install-cloudflared
```

## Build

```
cargo tauri build --no-bundle                                                         # Linux app
cargo build --release --manifest-path fleet-agent/Cargo.toml --target x86_64-unknown-linux-musl
cargo tauri android build --apk --target aarch64                                      # Android (sign it afterwards)
packaging/make-release.sh                                                             # tarball + checksums
```
