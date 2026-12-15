# Fleet

One app for all your computers and servers, on Linux and Android.
See what is online, open an SSH terminal, wake a sleeping PC, open remote desktop,
and pair your phone with your computer (notifications, text, screen mirroring).

Machines live in two tabs: **Personal computers** and **Servers**.

## Install on Linux

The repo is private, so the installer uses the GitHub CLI (`gh auth login` once).

Personal computer (the app plus `fleet-qr`):

```
gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash
```

Server (only `fleet-qr`, a small static program, no desktop libraries):

```
gh release download -R viv1810x/c8-fleet -p install.sh -O - | bash -s -- --server
```

No `gh` on that machine? Use a token instead: `export GITHUB_TOKEN=…` (read access to the repo)
and run the same installer from a copy of `install.sh`. Or copy `fleet-qr` over with `scp`.

Start the app with `fleet`. Remove everything with `install.sh --uninstall`.
The app needs WebKitGTK 4.1 and GTK 3; the installer tells you the package command if they are missing.

## Install on Android

Download `fleet-*-android.apk` from the latest release and open it
(allow installs from this source when Android asks). Updates install over the old version.

## Add a machine with a QR code

1. On the machine, open a terminal and run `fleet-qr`.
2. In Fleet on the phone tap **+ → Scan a QR code** and point the camera at the terminal.
3. The details are filled in. Enter the password (or paste a key) once and tap Save.

`fleet-qr` fills in the name, address, SSH port and user, MAC address (for Wake-on-LAN) and a VNC/RDP link
when one is running. It picks the **Servers** tab on machines without a desktop. No password is ever put in the code.
Options: `fleet-qr --help` (for example `--host <tailscale-ip>` to add a machine you reach over Tailscale).

## Pair phone and computer

Open Fleet on the computer, tap ⇄, and scan the QR code from the phone (⇄ → Scan QR code, or the Scan option under +).

## Build

```
cargo tauri build --no-bundle                                                       # Linux app
cargo build --release --manifest-path fleet-qr/Cargo.toml --target x86_64-unknown-linux-musl
cargo tauri android build --apk --target aarch64                                    # Android (sign it afterwards)
packaging/make-release.sh                                                           # tarball + checksums
```
