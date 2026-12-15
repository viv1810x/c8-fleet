//! fleet-qr: prints a QR code that adds this machine to the Fleet app. No passwords are included.
use qrcode::{Color, EcLevel, QrCode};
use std::{env, fs, net::TcpStream, process::Command, time::Duration};

const HELP: &str = "fleet-qr: show a QR code that adds this machine to Fleet

Usage: fleet-qr [options]
  --name NAME      display name (default: this machine's hostname)
  --host ADDR      address the phone should use (default: this machine's LAN address;
                   use your Tailscale address to reach it from anywhere)
  --port N         SSH port (default: read from sshd config, else 22)
  --user NAME      SSH user (default: the current user)
  --group pc|server  which tab it goes in (default: guessed, servers have no desktop)
  --kind NAME      Linux, Windows, Mac or Other (default: Linux)
  --mac AA:BB:..   MAC address for Wake-on-LAN (default: this machine's)
  --ctrl URL       remote control link, e.g. vnc://host:5900 (default: guessed)
  --no-ssh         do not enable the SSH terminal
  --link           print only the fleet://add link (no picture)
  -h, --help       this text";

fn out(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).output().ok()?;
    if !o.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn pct(s: &str) -> String {
    let mut r = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => r.push(b as char),
            _ => r.push_str(&format!("%{:02X}", b)),
        }
    }
    r
}

fn listening(port: u16) -> bool {
    let a = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_ok()
}

fn sshd_port() -> u16 {
    let mut files = vec!["/etc/ssh/sshd_config".to_string()];
    if let Ok(rd) = fs::read_dir("/etc/ssh/sshd_config.d") {
        let mut v: Vec<String> = rd.flatten().map(|e| e.path().to_string_lossy().to_string()).collect();
        v.sort();
        files.splice(0..0, v); // drop-ins win over the main file
    }
    for f in files {
        if let Ok(t) = fs::read_to_string(&f) {
            for l in t.lines() {
                let mut w = l.split_whitespace();
                if w.next().map(|x| x.eq_ignore_ascii_case("port")) == Some(true) {
                    if let Some(p) = w.next().and_then(|p| p.parse().ok()) {
                        return p;
                    }
                }
            }
        }
    }
    22
}

fn has_desktop() -> bool {
    ["/usr/share/xsessions", "/usr/share/wayland-sessions"]
        .iter()
        .any(|d| fs::read_dir(d).map(|mut r| r.next().is_some()).unwrap_or(false))
}

fn main() {
    let mut name = None; let mut host = None; let mut port = None; let mut user = None;
    let mut group = None; let mut kind = None; let mut mac = None; let mut ctrl = None;
    let mut ssh = true; let mut link_only = false;
    let mut a = env::args().skip(1);
    while let Some(k) = a.next() {
        let mut val = || a.next().unwrap_or_else(|| { eprintln!("{k} needs a value"); std::process::exit(2) });
        match k.as_str() {
            "--name" => name = Some(val()),
            "--host" => host = Some(val()),
            "--port" => port = val().parse::<u16>().ok(),
            "--user" => user = Some(val()),
            "--group" => group = Some(val()),
            "--kind" => kind = Some(val()),
            "--mac" => mac = Some(val()),
            "--ctrl" => ctrl = Some(val()),
            "--no-ssh" => ssh = false,
            "--link" => link_only = true,
            "-h" | "--help" => { println!("{HELP}"); return; }
            _ => { eprintln!("Unknown option {k}\n\n{HELP}"); std::process::exit(2); }
        }
    }

    let route = out("ip", &["-4", "route", "get", "1.1.1.1"]).unwrap_or_default();
    let tok: Vec<&str> = route.split_whitespace().collect();
    let after = |w: &str| tok.iter().position(|t| *t == w).and_then(|i| tok.get(i + 1)).map(|s| s.to_string());
    let host = host
        .or_else(|| after("src"))
        .or_else(|| out("hostname", &["-I"]).and_then(|s| s.split_whitespace().next().map(String::from)))
        .unwrap_or_else(|| { eprintln!("Could not work out this machine's address. Use --host."); std::process::exit(1) });
    let name = name
        .or_else(|| fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .or_else(|| out("hostname", &[]))
        .unwrap_or_else(|| host.clone());
    let user = user.or_else(|| env::var("USER").ok()).unwrap_or_default();
    let port = port.unwrap_or_else(sshd_port);
    let group = group.unwrap_or_else(|| if has_desktop() { "pc".into() } else { "server".into() });
    let mac = mac.or_else(|| {
        let dev = after("dev")?;
        fs::read_to_string(format!("/sys/class/net/{dev}/address")).ok().map(|s| s.trim().to_string())
    });
    let ctrl = ctrl.or_else(|| {
        if listening(5900) { Some(format!("vnc://{host}:5900")) }
        else if listening(3389) { Some(format!("rdp://{host}")) }
        else { None }
    });

    let mut link = format!("fleet://add?n={}&h={}&k={}&g={}&p={}&s={}",
        pct(&name), pct(&host), pct(&kind.unwrap_or_else(|| "Linux".into())), pct(&group), port, if ssh { 1 } else { 0 });
    if !user.is_empty() { link += &format!("&u={}", pct(&user)); }
    if let Some(m) = &mac { link += &format!("&m={}", pct(m)); }
    if let Some(c) = &ctrl { link += &format!("&c={}", pct(c)); }

    if link_only { println!("{link}"); return; }

    let code = QrCode::with_error_correction_level(link.as_bytes(), EcLevel::M).unwrap_or_else(|e| { eprintln!("QR error: {e}"); std::process::exit(1) });
    let w = code.width() as i32;
    let cells = code.to_colors();
    let dark = |x: i32, y: i32| x >= 0 && y >= 0 && x < w && y < w && cells[(y * w + x) as usize] == Color::Dark;
    let q = 2;
    println!();
    let mut y = -q;
    while y < w + q {
        let mut line = String::new();
        for x in -q..w + q {
            let (t, b) = (dark(x, y), dark(x, y + 1));
            line += &format!("\x1b[{};{}m▀", if t { 30 } else { 97 }, if b { 40 } else { 107 });
        }
        println!("  {line}\x1b[0m");
        y += 2;
    }
    println!();
    println!("  {name}  ·  {host}  ·  {}", if group == "server" { "Servers tab" } else { "Personal computers tab" });
    println!("  user {user}, SSH port {port}{}", mac.as_deref().map(|m| format!(", MAC {m}")).unwrap_or_default());
    if let Some(c) = &ctrl { println!("  remote control: {c}"); }
    if ssh && !listening(port) {
        println!("\n  Note: nothing is listening on SSH port {port} here yet. Install and start an SSH server");
        println!("  (for example: sudo apt install openssh-server  or  sudo pacman -S openssh && sudo systemctl enable --now sshd).");
    }
    println!("\n  In Fleet on your phone: tap + then Scan a QR code. No password is in the code.");
}
