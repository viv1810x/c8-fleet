//! `fleet-agent qr` (also run as `fleet-qr`): shows the QR code the Fleet app scans to add this machine.
//! It carries the address, SSH details and the agent's pairing key, so the code is secret: show it only to your own phone.
use crate::key;
use fleet_proto::{key_to_string, PORT};
use qrcode::{Color, EcLevel, QrCode};
use std::{env, fs, net::TcpStream, process::Command, time::Duration};

const HELP: &str = "fleet-qr: show a QR code that adds this machine to Fleet

Usage: fleet-qr [options]
  --name NAME        display name (default: this machine's hostname)
  --host ADDR        address the phone should use (default: this machine's LAN address).
                     If Tailscale is running here, its address is added by itself, so the
                     machine can be reached away from home too.
  --port N           SSH port (default: read from sshd config, else 22)
  --user NAME        SSH user (default: the current user)
  --group pc|server  which tab it goes in (default: guessed, servers have no desktop)
  --kind NAME        Linux, Windows, Mac or Other (default: Linux)
  --mac AA:BB:..     MAC address for Wake-on-LAN (default: this machine's)
  --no-agent         leave the agent key out (SSH terminal only)
  --link             print only the fleet://add link (no picture)
  -h, --help         this text

The code contains this machine's secret pairing key. Show it only to your own phone.";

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
    #[cfg(windows)]
    let mut files = vec![format!("{}\\ssh\\sshd_config", env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".into()))];
    #[cfg(not(windows))]
    let mut files = vec!["/etc/ssh/sshd_config".to_string()];
    if let Ok(rd) = fs::read_dir("/etc/ssh/sshd_config.d") {
        let mut v: Vec<String> = rd.flatten().map(|e| e.path().to_string_lossy().to_string()).collect();
        v.sort();
        files.splice(0..0, v);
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
    if cfg!(windows) {
        return true;
    }
    ["/usr/share/xsessions", "/usr/share/wayland-sessions"].iter().any(|d| fs::read_dir(d).map(|mut r| r.next().is_some()).unwrap_or(false))
}

pub fn run(args: Vec<String>) {
    let (mut name, mut host, mut port, mut user, mut group, mut kind, mut mac) = (None, None, None, None, None, None, None);
    let (mut agent, mut link_only) = (true, false);
    let mut a = args.into_iter();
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
            "--no-agent" => agent = false,
            "--link" => link_only = true,
            "-h" | "--help" => { println!("{HELP}"); return; }
            _ => { eprintln!("Unknown option {k}\n\n{HELP}"); std::process::exit(2); }
        }
    }
    let win = cfg!(windows);
    let route = if win { String::new() } else { out("ip", &["-4", "route", "get", "1.1.1.1"]).unwrap_or_default() };
    let tok: Vec<&str> = route.split_whitespace().collect();
    let after = |w: &str| tok.iter().position(|t| *t == w).and_then(|i| tok.get(i + 1)).map(|s| s.to_string());
    let mac_os = cfg!(target_os = "macos");
    // a Mac has no `ip`: ask the system which address and which network port it uses to reach the network
    let mac_dev = if mac_os { out("route", &["-n", "get", "default"]).and_then(|s| s.lines().find_map(|l| l.trim().strip_prefix("interface:").map(|v| v.trim().to_string()))) } else { None };
    let host = host
        .or_else(|| after("src"))
        .or_else(|| if mac_os || win { None } else { out("hostname", &["-I"]).and_then(|s| s.split_whitespace().next().map(String::from)) })
        .or_else(|| {
            let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?; // no packet is sent
            s.connect("192.0.2.1:9").ok()?;
            Some(s.local_addr().ok()?.ip().to_string()).filter(|ip| !ip.starts_with("127.") && ip != "0.0.0.0")
        })
        .unwrap_or_else(|| { eprintln!("Could not work out this machine's address. Use --host."); std::process::exit(1) });
    let name: String = name.unwrap_or_else(crate::sys::hostname);
    let user = user.or_else(|| env::var(if win { "USERNAME" } else { "USER" }).ok()).unwrap_or_default();
    let port = port.unwrap_or_else(sshd_port);
    let group: String = group.unwrap_or_else(|| if mac_os || has_desktop() { "pc".into() } else { "server".into() });
    let mac = mac.or_else(|| fs::read_to_string(format!("/sys/class/net/{}/address", after("dev")?)).ok().map(|s| s.trim().to_string())).or_else(|| {
        let text = out("ifconfig", &[mac_dev.as_deref()?])?;
        text.lines().find_map(|l| l.trim().strip_prefix("ether ").map(|v| v.trim().to_string()))
    }).or_else(|| {
        // Windows: the network adapter that has our address (for Wake-on-LAN)
        if !win || !host.chars().all(|c| c.is_ascii_digit() || c == '.') { return None; }
        let m = out("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &format!("(Get-NetAdapter -InterfaceIndex (Get-NetIPAddress -IPAddress '{host}').InterfaceIndex).MacAddress")])?;
        let m = m.lines().next()?.trim().replace('-', ":");
        (m.len() == 17).then_some(m)
    });
    let ssh = listening(port);

    let mut link = format!("fleet://add?n={}&h={}&k={}&g={}&p={}&s={}", pct(&name), pct(&host), pct(&kind.unwrap_or_else(|| if mac_os { "Mac".into() } else if win { "Windows".into() } else { "Linux".into() })), pct(&group), port, if ssh { 1 } else { 0 });
    if !user.is_empty() { link += &format!("&u={}", pct(&user)); }
    if let Some(m) = &mac { link += &format!("&m={}", pct(m)); }
    if agent {
        match key::load_or_create() {
            Ok(k) => {
                link += &format!("&ap={PORT}&ak={}", key_to_string(&k));
                if let Some(ts) = tailscale_ip() { link += &format!("&ts={}", pct(&ts)); }
            }
            Err(e) => eprintln!("Could not read the agent key: {e}"),
        }
    }
    if link_only { println!("{link}"); return; }

    let code = QrCode::with_error_correction_level(link.as_bytes(), EcLevel::L).unwrap_or_else(|e| { eprintln!("QR error: {e}"); std::process::exit(1) });
    let w = code.width() as i32;
    let cells = code.to_colors();
    let dark = |x: i32, y: i32| x >= 0 && y >= 0 && x < w && y < w && cells[(y * w + x) as usize] == Color::Dark;
    let q = 2;
    println!();
    let mut y = -q;
    while y < w + q {
        let mut line = String::new();
        let mut last = (0u8, 0u8);
        for x in -q..w + q {
            let (t, b) = (if dark(x, y) { 30 } else { 97 }, if dark(x, y + 1) { 40 } else { 107 });
            if (t, b) != last { line += &format!("\x1b[{t};{b}m"); last = (t, b); }
            line.push('▀');
        }
        println!("  {line}\x1b[0m");
        y += 2;
    }
    println!();
    println!("  {name}  ·  {host}  ·  {}", if group == "server" { "Servers tab" } else { "Computers tab" });
    println!("  user {user}{}", mac.as_deref().map(|m| format!(", MAC {m}")).unwrap_or_default());
    if agent { println!("  Fleet Agent key included: keep this code private."); }
    if !listening(PORT) && agent { println!("\n  The agent is not running yet. Start it with:  fleet-agent install-service"); }
    if !ssh {
        println!("  (No SSH server on port {port}; the terminal tab will be off. Controls and screen work through the agent.)");
        if win { println!("  (For the terminal, turn on OpenSSH Server: Windows Settings, System, Optional features.)"); }
    }
    if agent { println!("  {}", if tailscale_ip().is_some() { "Tailscale address included: works away from home when Tailscale is on." } else { "Home network only. For away from home, install Tailscale here and on your phone, then run this again." }); }
    println!("\n  In Fleet on your phone: tap Add, then Scan a QR code. In a browser or on a computer: run  fleet-qr --link  and paste it.");
}

/// This machine's Tailscale IPv4 address, if Tailscale is installed and connected.
pub(crate) fn tailscale_ip() -> Option<String> {
    let v4 = |ip: &str| ip.split('.').count() == 4 && ip.split('.').all(|p| p.parse::<u8>().is_ok());
    // FLEET_TAILSCALE_IP says it outright: for the tests, and for a machine that keeps the tailscale program somewhere unusual
    if let Ok(ip) = std::env::var("FLEET_TAILSCALE_IP") {
        let ip = ip.trim().to_string();
        return v4(&ip).then_some(ip);
    }
    let run = |program: &str| {
        let mut c = std::process::Command::new(program);
        c.args(["ip", "-4"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        // (the Windows agent has no console of its own, and asking Tailscale must not flash one up on the desktop)
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        c.output().ok()
    };
    let o = run("tailscale").or_else(|| {
        if cfg!(windows) {
            run("C:\\Program Files\\Tailscale\\tailscale.exe")
        } else if cfg!(target_os = "macos") {
            // the Mac app is its own command-line program when it is given arguments
            run("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
        } else {
            None
        }
    })?;
    let ip = String::from_utf8_lossy(&o.stdout).lines().next()?.trim().to_string();
    (o.status.success() && v4(&ip)).then_some(ip)
}
