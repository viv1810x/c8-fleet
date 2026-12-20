# Third-party software in Fleet

Fleet's own code, its icon, its interface icons and its screenshots were made for Fleet and are under the
[MIT licence](LICENSE). Fleet also builds on the open-source work below. Each keeps its own licence.

## Shipped in the interface (`dist/`)

**xterm.js** and **@xterm/addon-fit** (`dist/xterm.js`, `dist/xterm.css`, `dist/addon-fit.js`), the terminal.

```
Copyright (c) 2017-2019, The xterm.js authors (https://github.com/xtermjs/xterm.js)
Copyright (c) 2014-2016, SourceLair Private Company (https://www.sourcelair.com)
Copyright (c) 2012-2013, Christopher Jeffrey (https://github.com/chjj/)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

## Built into the programs

The apps, Fleet Agent and Fleet Web are written in Rust and Kotlin and link these libraries (and the libraries they
depend on). The exact versions are in each `Cargo.lock`; run `cargo tree` in a crate's folder for the full list.

| Library | Used for | Licence |
| --- | --- | --- |
| Tauri, wry, tao and the Tauri plugins (opener, barcode scanner) | The app shell on Linux and Android | MIT or Apache-2.0 |
| tokio | Networking | MIT |
| snow | The Noise protocol (encryption between app and agent) | Apache-2.0 or MIT |
| blake2 and the other RustCrypto crates | Hashing and SSH cryptography | MIT or Apache-2.0 |
| russh, ssh-key | The SSH terminal | Apache-2.0 |
| aws-lc-rs / ring | Cryptography for SSH | ISC, Apache-2.0, OpenSSL-style (see each crate) |
| serde, serde_json | Reading and writing JSON | MIT or Apache-2.0 |
| axum, hyper, tower | Fleet Web's HTTP server | MIT |
| tiny_http, ureq | Phone-to-computer pairing | MIT or Apache-2.0 |
| qrcode | QR codes | MIT or Apache-2.0 |
| zbus, ashpd | Talking to the Linux desktop (screen sharing, power, media) | MIT |
| windows (Microsoft's Rust bindings) | Talking to Windows in Fleet Agent for Windows | MIT or Apache-2.0 |
| jpeg-encoder | Packing screen pictures in Fleet Agent for Windows | MIT or Apache-2.0, and the IJG licence |
| uuid, base64, libc, getrandom | Utilities | MIT or Apache-2.0 |
| AndroidX libraries, Kotlin standard library | The Android app | Apache-2.0 |
| Google ML Kit barcode scanning (through Google Play services) | Reading QR codes on Android | Google's ML Kit terms |

At run time Fleet Agent uses programs already on the machine: GStreamer and PipeWire (screen picture), systemd,
and the desktop's portals. They are not shipped with Fleet.

Fleet Agent for Windows is based in part on the work of the Independent JPEG Group (through jpeg-encoder).

Fleet is not affiliated with or endorsed by Tailscale, Google, GitHub or any of the projects above. Their names are
used only to say what Fleet works with.
