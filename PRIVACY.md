# Fleet privacy

Short version: **Fleet has no servers, no accounts, no ads and no analytics. The developer of Fleet receives nothing
from you, ever.** Everything Fleet handles stays on your own devices or travels directly between them, encrypted.

This page names every piece of data Fleet touches, where it is kept and where it goes. It covers the phone app
(Android), the computer app (Linux, Mac, Windows), Fleet Agent (the service on each machine) and Fleet Web (the optional
browser version you host yourself).

Last updated: 22 December 2026, for Fleet 2.0.

## What Fleet keeps on your device

All of this is stored only on the device where you entered it, in the app's private folder, readable only by you.

| Data | Why | Where |
| --- | --- | --- |
| Your machines: name, address, Tailscale address, MAC address, tab and system type | To list them, check whether they are online and wake them | `devices.json` |
| SSH details: port, username, and the password or private key **if you choose to save them** | To open a terminal without asking each time | `devices.json` |
| SSH host-key fingerprint of each machine | To warn you if a machine's identity changes | `devices.json` |
| Fleet Agent pairing key of each machine | To prove to the machine that this app may control it | `devices.json` |
| Your 3D printers: name, address, kind, the key, password or access code the printer wants, its serial number where the printer goes by one, and which camera to show | To show and control them | `devices.json` |
| A file on its way to a printer, and for Elegoo printers the last 12 G-code files sent (they cannot hand a file back, and Fleet needs it to draw the model) | To send it, and to draw the print | The app's cache folder; on a computer that passes it on, Fleet Agent's folder |
| For Bambu Lab printers: a fingerprint of the certificate each printer showed when you added it | To refuse anything else that later answers in the printer's place | The same folders (`trust.json`) |
| Phone and computer pairing: the other device's name, its addresses and the secret the two share | To keep the phone and the computer connected | `desktop.json` on the phone, `phones.json` on the computer |
| Your look and options: theme, accent, text size, machine colours, which machines are pinned, the choices under Settings, whether you saw the introduction | Preferences | the app's local storage |
| The lock, if you turn it on: a salted hash of your PIN (never the PIN itself), its length and the number of wrong tries | To ask for the PIN when Fleet opens | the app's local storage |

**The lock is a lock on the app's door, not encryption.** It keeps someone who picks up your unlocked device out of
Fleet. What Fleet has stored is protected by the device itself (its screen lock and storage encryption), as before.

**Backups are files you make.** *Settings → Backup* writes your list of machines to a file in your Downloads
folder, only when you ask. You choose whether passwords and keys go into it. With them, the file opens your
machines for whoever has it, so keep it somewhere private; Fleet says so when it writes one. Fleet sends that file
nowhere.

**It is not in Android's backups.** From 2.0 the Android app keeps its data out of Android's cloud backup and out
of the copy Android makes when you set up a new phone, because that data holds the keys to your machines. To move
your list to another phone, use *Settings → Backup*. (Earlier versions did not opt out, so a phone with Android's
backup switched on may still hold an older copy in your own Google account. Deleting that phone's backup in
Google's backup settings removes it.)

Uninstalling the app on Android (or clearing its data) deletes all of it. On a computer, delete the folder:
`~/.local/share/com.c8.fleet` on Linux, `~/Library/Application Support/com.c8.fleet` on a Mac,
`%APPDATA%\com.c8.fleet` on Windows.

## What travels, and to whom

Fleet only ever talks to **your own devices**: the machines you added and the computer or phone you paired.

| From → to | What | Protection |
| --- | --- | --- |
| App → your machine (Fleet Agent) | Your requests (screen, mouse and keyboard, power, sound, brightness, files, programs) and the answers, including the live picture of that machine's screen and any file you download | Encrypted end to end (Noise protocol, ChaCha20-Poly1305) with the pairing key from the QR code |
| App → your machine (SSH) | The terminal session, your SSH username and password or key | SSH's own encryption |
| App → your network | A Wake-on-LAN packet with the machine's MAC address; a connection test to see whether a machine is online | Local network only |
| App → your 3D printer | Your requests (state, files, start, pause, cancel), the files you send, the printer's key, password or access code, and back: its state, file list, G-code and camera pictures | **Not encrypted** with Klipper, PrusaLink, Elegoo and Creality printers and with print servers: they speak plain HTTP on the local network, and Fleet speaks it with them. Encrypted (TLS) with Bambu Lab printers; Fleet remembers the certificate a printer showed when you added it. Local network only |
| App → your computer (Fleet Agent) → your 3D printer | The same, when the printer is reached through one of your computers (away from home, or for its USB camera). The printer's key travels with each request and is not kept by the agent | Encrypted end to end up to that computer; from there to the printer on its local network as in the row above |
| App → your network, when you tap *Find my printer* | A question to every address of your home network (the one this device is on) on the ports printers use, and one broadcast packet that Elegoo printers answer. Fleet also listens for a few seconds for the announcements that Bambu Lab printers send to everyone on the network | Local network only; Fleet does not look on networks that are not private |
| Phone → your paired computer | Phone model, battery level and charging state, media volume, what is playing (title, artist, app) and whether the phone is ringing | Encrypted link, key made when pairing |
| Phone → your paired computer | **Your notifications** (app name, title, text), only if you turn this on and grant Notification access. Ongoing and private notifications are skipped. Shown on the computer and not stored | Same encrypted link |
| Phone → your paired computer | The machines and printers you added on the phone (without SSH passwords, SSH keys or printer keys), so the computer app lists them too; the phone's network address | Same encrypted link |
| Computer → your paired phone | The computer's name, its machine and printer list (without passwords or keys), text you choose to send to the phone, and play / pause / volume / ring requests | Encrypted |

Away from home, Fleet reaches a machine through **Tailscale**, if you installed it on both devices. Tailscale is a
separate product with its own privacy policy; Fleet's traffic inside it is still encrypted end to end by Fleet.
Fleet itself has no relay or cloud service in between.

Pairing a phone with a computer uses the 6-digit code on the computer's screen. The code is never sent: it is turned
into a key, and a wrong code simply cannot be decrypted.

## What Fleet Agent can do on a machine

Fleet Agent runs on a machine (Linux, Mac or Windows) you installed it on. Anyone who holds that machine's pairing key (it is in the QR code
and in `fleet-qr --link`) can, as your user on that machine: see and control the screen (the desktop asks you once to
allow this), read, download, create and delete your files, list and stop your programs, change volume and
brightness, and lock, sleep, restart or shut it down. **Treat the QR code and the link like a password.** Run
`fleet-agent reset-key` to cut off every app that had the old key. The agent stores only its key and the desktop's
"allow screen sharing" answer in `~/.config/fleet-agent`. On a Mac, macOS itself asks you to allow Screen Recording
and Accessibility for it. The agent notes when it starts, errors, and when an app connects or disconnects (with that
app's network address) in the machine's own log: the systemd journal on Linux, `~/Library/Logs/fleet-agent.log` on a
Mac, `%APPDATA%\fleet-agent\agent.log` on Windows. On Windows the agent keeps its key in `%APPDATA%\fleet-agent`,
adds itself to the programs that start when you sign in, and adds one Windows Firewall rule that lets other devices
reach its port (47801); a device still needs the pairing key to get any answer. While its screen is being watched,
the Windows agent also notes every half minute how many pictures it made and how long they took (sizes and
milliseconds, never what was on the screen). It records nothing about what you do while connected, and sends nothing anywhere except to the app that is
connected to it.

Since 1.2 the agent can also talk to 3D printers on its network for a connected app (state, files, sending a file,
start, pause, cancel, the camera), look for printers on its network when the app asks, and read a USB camera
plugged into its computer when the app asks for a picture. It does this only on request and keeps no printer keys.

## Fleet Web (optional, self-hosted)

If you run Fleet Web on your own server, that server stores your password as a salted hash, your sign-in sessions,
and the same machine list as the app (including saved SSH passwords and agent keys) in its data folder, readable
only by the account that runs it. Your browser gets one cookie (`fleet_s`) that keeps you signed in. Serve it over
HTTPS or Tailscale so your password is not sent in the clear.

## Android permissions

| Permission | Used for |
| --- | --- |
| Internet, network state, local network (Nearby devices on Android 16 and later) | Reaching your own machines |
| Camera | Scanning a machine's QR code. The picture is processed on the phone and is not saved or sent |
| Notification access (you grant this by hand in Settings; optional) | Showing your phone's notifications on your paired computer, and reading what is playing |
| Foreground service, post notifications | Keeping the link to your computer open in the background, with a visible notification you can turn off |
| Vibrate | A short buzz when a code is scanned |

Fleet does not use your location, contacts, microphone, photos, messages or advertising ID.

## Other parties

- **Google ML Kit** reads QR codes on the phone (through Google Play services). The camera picture never leaves
  the phone. ML Kit itself may send Google technical usage and diagnostic information about the scanner, as described
  in Google's ML Kit data disclosure. Fleet adds nothing to it.
- **GitHub** hosts the downloads. Downloading or updating Fleet contacts GitHub like any other download.
- Links you open from Fleet (a machine's "remote link") open in your browser or the app registered for them.

## Google Play "Data safety" answers

Fleet's own code sends nothing to the developer or to anyone else: what you enter is processed on the device or
sent only to your own machines. The one thing that does leave the phone for a company is what the QR scanner
library (Google ML Kit, through Google Play services) reports to Google about itself. That is what the form
declares:

- Does the app collect or share any of the required user data types? **Yes, collected**, because of that library:
  *App info and performance: Diagnostics* and *Device or other IDs*. Purpose: **Analytics**. Collection is not
  optional. **Not shared** with third parties.
- Is all of that data encrypted in transit? **Yes** (Google sends it over HTTPS).
- Can users request that the data is deleted? **No**: it is Google's diagnostic data, and Fleet has no copy to
  delete. Everything Fleet itself keeps is removed by clearing the app's data or uninstalling it.
- Not declared, because it never goes to the developer or a third party: your machines, keys, files, notifications
  and printer traffic, which travel only between your own devices as the tables above say (some of it, to printers
  on your own network, in the printers' own unencrypted protocols).

## Children

Fleet is a tool for managing your own computers. It is not directed at children and knowingly collects nothing from
anyone.

## Changes and contact

Changes to this page are recorded in the project's history on GitHub. Questions: open an issue at
<https://github.com/viv1810x/c8-fleet/issues>.
