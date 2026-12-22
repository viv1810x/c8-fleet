# Fleet

One app for all your computers and servers. See what is online, **see and control the screen**, open a terminal,
wake a sleeping PC, and reach power, sound, files and running programs, from your phone, your computer or a browser.
It also watches and runs your **3D printers**: the print, its layers, the camera and the printer's storage.

- Apps for **Android**, **Linux**, **Mac** and **Windows**, with the same design on all of them.
- **Fleet Web**: the same app in a browser (iPhone, tablet, any computer), hosted on your own machine.
- **No account, no cloud, no tracking.** Fleet talks straight to your machines, encrypted end to end.
  See [PRIVACY.md](PRIVACY.md) for exactly what data Fleet handles.

Website: <https://viv1810x.github.io/c8-fleet/>

Fleet also pairs your phone with your computer: the phone's notifications show on the computer, and the computer can
play, pause and skip its music, change its volume and make it ring.

## New in 2.0

- **A new design.** Calmer screens, a bar at the bottom of the phone for Computers, Servers and Printers, and on a
  computer the list stays at the left while a machine is open beside it.
- **Search, order and pins.** Find a machine by name or address, sort the lists as added, by name or online first,
  and pin the ones you use most to the top.
- **Settings.** Themes and text size, which list Fleet opens with, how often it looks for changes, the picture of
  the remote screen, pointer speed and scrolling direction, the terminal's text size, °C or °F, and whether Fleet
  asks before it sleeps, restarts or shuts a machine down.
- **A lock.** A PIN that Fleet asks for when it opens and when you come back to it. (It keeps someone who picks up
  your device out of Fleet; it does not encrypt what Fleet has stored.)
- **Backups.** Save your list of machines to a file, with or without passwords and keys, and add it on another
  device.
- **More printers.** Bambu Lab printers in their local network mode and Creality printers with their own software.
- **The model from all sides.** Open a print's or a file's model large and turn it, tilt it, bring it closer and
  move it. A file you are looking at can be printed from there. Several files can be sent to a printer in one go.
- **Away from home, set up for you.** *Settings → Away from home* takes you through Tailscale in four steps and
  asks your computers for their Tailscale addresses, so no code has to be scanned again.

## How it fits together

| Piece | Where it runs | What it does |
| --- | --- | --- |
| **Fleet** (the app) | Your phone (Android) and your computer (Linux, Mac, Windows) | Lists your machines and controls them |
| **Fleet Agent** | Every machine you want to control (Linux, Mac or Windows) | Gives the app the screen, power, sound, files and more |
| **Fleet Web** (optional) | One always-on machine | Serves the app to any browser, behind a password |

## What you can do with a machine

| Area | What you can do |
| --- | --- |
| Screen | See the desktop live, move the mouse, click, scroll, type, press keys (Ctrl, Alt, arrows, …). Several monitors are supported |
| Terminal | A full SSH terminal |
| Power | Wake (Wake-on-LAN), lock, sleep, restart, shut down |
| Sound and media | Volume, mute, play / pause / next / previous |
| Brightness, keep awake | Screen backlight; stop sleep and screen blanking |
| System | Processor, memory, disk, temperature, battery, uptime; list and close programs |
| Files | Browse, make folders, delete, download |

On Linux the screen needs a Wayland desktop with PipeWire and GStreamer (`gst-launch-1.0` with the `pipewiresrc` and `jpegenc`
plugins). The desktop asks once whether to allow screen sharing and remembers the answer. Everything else works on any
Linux with systemd, including servers with no desktop.

## 3D printers

The **Printers** tab lists your 3D printers. For each one:

| Area | What you can do |
| --- | --- |
| The print | Progress, layer, time so far and time left, temperatures. Pause, go on, cancel |
| The model | The print drawn from its G-code, up to the layer being printed, in 3D or seen from above. Any file on the printer can be looked at before printing it, and printed from its picture. Opened large, the model can be turned, tilted, brought closer and moved, with a finger or the mouse |
| Camera | The printer's own camera, a camera address you enter, or a USB camera plugged into a Linux computer that runs Fleet Agent |
| Files | The printer's storage: browse it, send one file or several at once from this phone or computer (one file can be printed at once if you like), start a stored file, delete |

**Adding a printer.** Open the Printers tab and tap *Find my printer*. Fleet looks on your network and lists what it
finds; one tap adds it. A key is only asked for where the printer wants one, and Fleet says where to find it (on a
print server you just press *Allow* on its own page; a Bambu Lab printer shows its access code on its screen).
A printer can also be added by typing its address.

**Away from home.** A printer is reached directly on its network. When this device is somewhere else, Fleet goes
through one of your computers that runs Fleet Agent 1.2 or newer on the printer's network (2.0 or newer for Bambu
Lab and Creality printers). Fleet looks for such a
computer by itself when you add a printer; it can be changed under the printer's *Edit*.

**A USB camera.** Plug it into a Linux computer that runs Fleet Agent and has `ffmpeg` (or GStreamer) installed,
then pick it under the printer's *Edit*, *Camera*.

**Which printers.** Fleet can be used with printers that speak one of these six (the last two from version 2.0):

| The printer runs | Notes | How it was checked |
| --- | --- | --- |
| Klipper with Moonraker (the software behind Mainsail and Fluidd) | Many printers ship with it, among them Elegoo's Neptune 4 family; on others the owner has installed it | Against the real Moonraker, with a stand-in for Klipper |
| A print server | The open-source web interface people run on a small computer wired to the printer's USB port, the kind that hands out application keys. Also the way to use a printer that has no network of its own | Against the real program, version 2.0, with its virtual printer |
| PrusaLink | Binary G-code (`.bgcode`) can be sent and printed, but its model is not drawn yet | Against a stand-in written from Prusa's description of PrusaLink |
| Elegoo's network protocol SDCP, version 3 | Centauri Carbon and recent resin printers such as Saturn 4 Ultra and Mars 5 Ultra. Resin prints have no path to draw, so they show the layer count only. Cameras that only offer RTSP are not shown | Against a stand-in written from the protocol's description |
| Bambu Lab's local network mode | A1, A1 mini, P1P, P1S, X1 Carbon, X1E, P2S and the H2 family. Asks for the access code on the printer's screen. Watching a print works as the printer comes; to start, pause and stop prints from Fleet, current printer software wants *LAN Only Mode* and *Developer Mode* turned on at the printer, and Fleet says so when that is the case. Prints sliced 3MF files (`.gcode.3mf`); with a filament changer, a print started from Fleet takes the filament in its first slot. The cameras of the A1 and P1 families are shown; the video cameras of the X1, P2S and H2 families are not | Against a stand-in written from what the community has documented about these printers. Never against a real Bambu Lab printer |
| Creality's own software (the local interface its slicer uses) | K1, K1C, K1 Max and K1 SE, Ender-3 V3, V3 KE and V3 Plus as they come. Asks for no key. The printer lists all its files in one list, without folders. The camera of the K1 family is shown; cameras that only offer WebRTC are not. A print started from Fleet takes the filament on the spool holder | Against a stand-in written from how an open-source slicer talks to these printers and from what their users have documented. Never against a real Creality printer |

**By maker**, for the printers that sell most:

| Maker | Printers | How Fleet reaches them |
| --- | --- | --- |
| Bambu Lab | A1, A1 mini, P1P, P1S, X1 Carbon, X1E, P2S, H2 family | Their local network mode, with the access code. Starting, pausing and stopping from Fleet needs *LAN Only Mode* and *Developer Mode* on current printer software |
| Creality | K1 family; Ender-3 V3, V3 KE, V3 Plus | Creality's own software |
| | K2 family, Hi | Klipper's Moonraker, which these run next to Creality's software; Fleet finds them as Klipper printers |
| | Ender-3 V3 SE and older printers without a network | Through a print server |
| Elegoo | Neptune 4, 4 Pro, 4 Plus, 4 Max | Klipper with Moonraker, as they come |
| | Centauri Carbon; Saturn 4 Ultra, Mars 5 Ultra | SDCP 3 |
| | Centauri Carbon 2 | Not yet: it speaks another protocol |
| | Neptune 3 and older | Through a print server |
| Prusa | MK4, MK4S, MK3.9, MINI+, XL, CORE One | PrusaLink, built in |
| | MK3S+ | PrusaLink, or a print server on a Raspberry Pi |
| Anycubic | Kobra 2, Kobra 3 and Kobra S1 families | Not yet with their own software. Yes where the owner has put Klipper with Moonraker on them |
| Qidi, Sovol's Klipper models, Voron and other Klipper printers | | Klipper with Moonraker |
| FlashForge, AnkerMake | Adventurer 5M, M5 | Not yet with their own software |

**What was checked on a real printer.** Only reading: an Elegoo Neptune 4 Pro was asked how it is, for its files
and for the picture of a model; nothing was started, paused or stopped on it. Everything else was checked against
the real Moonraker and print-server programs and against stand-ins, as the first table says. The first times you
start, pause or cancel a print from Fleet, stay near the printer. Also not covered yet: Elegoo printers with older
network software, and USB cameras on Mac and Windows computers.

Tests: `packaging/test-printers.sh` checks every request against pretend printers (`packaging/printer-sim.py`), and
`packaging/test-printer-ui.sh` drives the real page in a headless Chrome against them, directly and through an agent.

## Install

### Linux computer (the app and Fleet Agent)

```
curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash
```

Start it with `fleet` or from your app menu. The app needs WebKitGTK 4.1 and GTK 3; the installer tells you the
package command if they are missing.

### Server (only Fleet Agent: one small static program)

```
curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --server
```

The installer starts Fleet Agent as a user service that runs at login (and, with lingering enabled, at boot).
Without systemd, run `fleet-agent run` yourself. Nothing needs root. Downloads are checked against `SHA256SUMS`.
Remove everything with `install.sh --uninstall`.

### Mac and Windows (the app)

Download from the [latest release](https://github.com/viv1810x/c8-fleet/releases/latest):

- **Mac**: `fleet-<version>-macos.dmg` (Apple and Intel chips). Open it and drag Fleet to Applications. The app is
  not signed with an Apple developer account, so the first time right-click it and choose Open; if macOS still
  refuses, allow it under System Settings, Privacy & Security, or run
  `xattr -dr com.apple.quarantine /Applications/Fleet.app`.
- **Windows** (10 or 11, 64-bit): `fleet-<version>-windows-x64-setup.exe`. Windows may show "Windows protected your
  PC" because the installer is not signed: choose More info, then Run anyway. Allow Fleet through the firewall on
  private networks when asked, so your phone can pair with it.

The app controls your other machines and pairs with your phone.

**Controlling a Mac**: Fleet Agent also runs on macOS. In Terminal on the Mac:

```
curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash
```

Then run `~/.local/bin/fleet-qr` and scan the code. The first time you open the Mac's screen, allow `fleet-agent`
under Screen Recording and Accessibility in System Settings. On a Mac the agent gives you the screen, mouse and
keyboard, stats, programs, files, volume, keep-awake and power; brightness and media keys are not there yet.

**Controlling a Windows PC**: Fleet Agent also runs on Windows 10 and 11 (64-bit). In PowerShell on the PC (as
yourself, not as administrator):

```
irm https://github.com/viv1810x/c8-fleet/releases/latest/download/install.ps1 | iex
```

Windows asks once for permission to let the agent through the firewall. Then run `fleet-qr` and scan the code. The
agent starts by itself when you sign in. It gives you the screen, mouse and keyboard, stats, programs, files (all
drives), volume, what is playing, laptop brightness, keep-awake and power. Good to know:

- It works while you are signed in. Windows keeps the sign-in screen, the lock screen and "Do you want to allow this
  app" prompts away from ordinary programs, so Fleet cannot see or click those; if you lock the PC from Fleet, you
  unlock it at the PC.
- Programs you started "as administrator" ignore Fleet's mouse and keyboard, for the same reason.
- The terminal tab needs Windows' own OpenSSH Server (Settings, System, Optional features).
- The programs are not signed with a paid certificate, so antivirus software may ask about them.
- If the picture feels slow, run `fleet-agent bench` on the PC: it shows how long each step of making a picture
  takes there. While someone is watching, the agent writes the same figures to its log
  (`%APPDATA%\fleet-agent\agent.log`) every half minute.

To remove it: `fleet-agent uninstall-service`, then delete `%LOCALAPPDATA%\Programs\Fleet Agent`.

### Android

Download `fleet-<version>-android.apk` from the [latest release](https://github.com/viv1810x/c8-fleet/releases/latest)
and open it (allow installs from this source when Android asks). Updates install over the old version.
On newer Android versions, allow access to devices on your local network when asked, so Fleet can reach your machines.

## Add a machine

1. On the machine, run `fleet-qr` in a terminal. It shows a QR code.
2. In Fleet on your phone tap **Add**, then **Scan a QR code**.
   In the computer app or a browser, run `fleet-qr --link` instead and paste the link it prints.
3. Check the details and save. For the terminal, Fleet asks for the SSH password when you first connect.

The code carries the machine's name, address, SSH port and user, MAC address (for Wake-on-LAN), its Tailscale address
if it has one, and the Fleet Agent pairing key. **Treat the code and the link like a password**: whoever has them can
control that machine. No SSH password is ever in the code. `fleet-agent reset-key` makes a new key and cuts off every
app that had the old one.

Machines live in two tabs, **Computers** and **Servers**. `fleet-qr` picks the right one; change it any time under Edit.

## Away from home: Tailscale

At home Fleet connects directly over your own network. To reach your machines from anywhere, use
[Tailscale](https://tailscale.com) (a free private network between your devices):

1. Install Tailscale on your phone (or wherever you use Fleet) from <https://tailscale.com/download>, open it and
   sign in.
2. Install Tailscale on every machine you want to reach and sign in with the same account. For a server without a
   desktop, the download page gives one command to run.
3. In Fleet, open *Settings → Away from home* and tap *Check my machines*, at home, with the machines switched on.
   Fleet asks each computer that runs Fleet Agent 2.0 or newer for its Tailscale address and remembers it. (With an
   older agent, run `fleet-qr` on the machine again and scan the new code; it carries the address. For a machine
   without Fleet Agent, type its Tailscale address under *Edit → More options*.)
4. When you are out, switch Tailscale on, on your phone.

The page lists your machines and says which are ready and what the others need. Printers need no Tailscale of their
own: away from home Fleet reaches a printer through one of your computers at home.

Fleet tries the home address first and falls back to the Tailscale address by itself, so one entry works at home and
away. A machine reached that way shows "via Tailscale". Fleet has no relay or cloud service of its own: if a
machine is on neither your network nor Tailscale, Fleet cannot reach it, and nobody else can either.

## Pair your phone with your computer

Open Fleet on the computer, click the phone icon and scan the code it shows with Fleet on the phone (Add, then Scan a
QR code). One scan adds the computer to the phone and pairs the two apps. After that:

- your phone's notifications show on the computer (turn it on in Fleet on the phone, under Computer),
- the computer can play, pause and skip the phone's music, change its volume and make it ring,
- machines you add on the phone appear in the computer app too.

Unpairing on either side removes the pairing on both. Phone and computer need to be on the same network for this.

## Fleet Web: Fleet in a browser

For an iPhone, a tablet, or a computer where you cannot install anything. Run it on one always-on machine:

```
curl -fsSL https://github.com/viv1810x/c8-fleet/releases/latest/download/install.sh | bash -s -- --web
```

Then open `http://<that-machine>:47810` and **choose a password straight away** (the first visitor sets it).
Add machines with Add, then paste the link from `fleet-qr --link`. Away from home, open it over Tailscale; for HTTPS
(and a proper home-screen app on iPhone) put it behind `tailscale serve`. Details in [fleet-web/](fleet-web/README.md).

## Home-screen widgets (Android)

Long-press the home screen, choose Widgets, then Fleet:

- **Fleet machines**: up to five machines with online/offline status and a **Wake** button for sleeping PCs.
- **Fleet status**: "3 / 5 machines online" at a glance.

They refresh every 30 minutes, when you tap ↻, and whenever you leave the app.

## Security in short

- App ↔ Fleet Agent: Noise protocol (`NNpsk0`, X25519, ChaCha20-Poly1305, BLAKE2s) with a 256-bit key that only
  travels in the QR code or link. A client without the key never gets past the handshake.
- Phone ↔ computer pairing: keyed with the 6-digit code on the computer's screen, which is never sent. Everything
  after that uses a key made while pairing.
- SSH: host keys are remembered on first use and checked afterwards. Passwords are only stored if you ask.
- Saved machines (which can include SSH passwords and agent keys) are kept in a file only your user can read.
- Fleet Agent listens on port 47801, the computer app on 47800 and 47804 (phone pairing), Fleet Web on 47810.
  None of them needs to be opened to the internet, and you should not do so.

Found a security problem? Please open an issue, or contact the maintainer privately through GitHub first if it is
sensitive.

## Commands

```
fleet-qr                      show the QR code that adds this machine (fleet-qr --help for options)
fleet-qr --link               print the same thing as a link to paste
fleet-agent run               run in the foreground
fleet-agent install-service   install and start it as a systemd user service
fleet-agent uninstall-service stop and remove it
fleet-agent reset-key         create a new pairing key
fleet-agent bench             Windows: time each step of making a screen picture on this PC
```

## Build from source

Needs Rust, the Tauri CLI (`cargo install tauri-cli`), and for Android the Android SDK and NDK.

```
cargo tauri build --no-bundle                                                           # Linux app (run in src-tauri/)
CC_x86_64_unknown_linux_musl=gcc cargo build --release --manifest-path fleet-agent/Cargo.toml --target x86_64-unknown-linux-musl
CC_x86_64_unknown_linux_musl=gcc cargo build --release --manifest-path fleet-web/Cargo.toml --target x86_64-unknown-linux-musl
cargo tauri android build --apk --target aarch64                                        # Android (sign it afterwards)
cargo tauri build --bundles dmg    /    cargo tauri build --bundles nsis                   # on a Mac / on Windows
packaging/make-release.sh                                                               # tarballs + checksums
```

The Mac and Windows downloads of a release (the apps and both agents) are built by `.github/workflows/desktop.yml`
when a version tag is pushed. That build also installs the Windows agent on the build machine and tries it out
(`packaging/test-agent-windows.ps1`): stats, files, a real screen picture, clicks and typing.

Tests: `cargo test` in `fleet-proto/`, and `cargo test --lib -- --test-threads=1` in `src-tauri/` (close the Fleet
app first; the tests use its ports).

## Licence

Fleet is free software under the [MIT licence](LICENSE): use it, change it and share it, as long as the copyright
notice stays with it. It comes with no warranty.

## Credits

Fleet builds on open-source software, listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## Names of other products

Fleet is an independent project. It is not made, supported or endorsed by the makers of any printer, printer
software or other product named here; their names are used only to say what Fleet can be used with, and belong to
their owners. Fleet uses none of their logos or code.
