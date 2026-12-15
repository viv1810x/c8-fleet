//! Reaching this machine from outside the home network through a Cloudflare Tunnel.
//!
//! Cloudflare carries HTTP and WebSocket traffic, so the agent also listens for WebSocket connections on the
//! loopback address only (port 47802), and `cloudflared` forwards the tunnel's hostname to it. The Fleet app
//! then connects to `wss://<hostname>` and runs the same encrypted handshake as on the local network, so
//! Cloudflare only ever sees ciphertext, and anyone without the pairing key is turned away at the handshake.
//!
//!   fleet-agent tunnel set <hostname> <token>   save the tunnel and restart the agent
//!   fleet-agent tunnel status
//!   fleet-agent tunnel off
//!   fleet-agent tunnel install-cloudflared      download cloudflared (checksum verified)
use serde_json::{json, Value};
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

pub const WS_PORT: u16 = 47802;

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn cfg_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("fleet-agent")
}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share")).join("fleet-agent")
}

fn cfg_path() -> PathBuf {
    cfg_dir().join("tunnel.json")
}

pub struct Config {
    pub host: String,
    pub token: String,
}

pub fn load() -> Option<Config> {
    let v: Value = serde_json::from_slice(&std::fs::read(cfg_path()).ok()?).ok()?;
    let host = v["host"].as_str()?.to_string();
    let token = v["token"].as_str()?.to_string();
    (!host.is_empty() && !token.is_empty()).then_some(Config { host, token })
}

/// The hostname that goes into the QR code, if a tunnel is set up.
pub fn host() -> Option<String> {
    load().map(|c| c.host)
}

fn valid_host(h: &str) -> bool {
    h.contains('.')
        && h.len() <= 253
        && !h.starts_with('.')
        && !h.ends_with('.')
        && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// Accepts the bare token, or the whole `cloudflared service install <token>` line Cloudflare shows.
fn extract_token(s: &str) -> String {
    let t = s.split_whitespace().rev().find(|w| w.len() > 40 && w.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_=+/.".contains(&b))).unwrap_or("");
    t.to_string()
}

fn find_cloudflared() -> Option<PathBuf> {
    let mine = data_dir().join("cloudflared");
    if mine.is_file() {
        return Some(mine);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("cloudflared")).find(|p| p.is_file())
}

fn restart_agent() {
    let _ = Command::new("systemctl").args(["--user", "restart", "fleet-agent"]).stderr(Stdio::null()).status();
}

pub fn cli(args: &[String]) {
    match args.first().map(|s| s.as_str()) {
        Some("set") => {
            let host = args.get(1).map(|s| s.trim().trim_start_matches("https://").trim_end_matches('/').to_lowercase()).unwrap_or_default();
            if !valid_host(&host) {
                eprintln!("Give the tunnel's hostname, for example: fleet-agent tunnel set fleet.example.com <token>");
                std::process::exit(2);
            }
            let mut tok = extract_token(&args[2..].join(" "));
            if tok.is_empty() {
                tok = extract_token(&std::env::var("FLEET_TUNNEL_TOKEN").unwrap_or_default());
            }
            if tok.is_empty() {
                eprint!("Paste the tunnel token (or the whole install command Cloudflare shows): ");
                let _ = std::io::stderr().flush();
                let mut l = String::new();
                let _ = std::io::stdin().read_line(&mut l);
                tok = extract_token(&l);
            }
            if tok.is_empty() {
                eprintln!("That does not look like a Cloudflare tunnel token.");
                std::process::exit(2);
            }
            std::fs::create_dir_all(cfg_dir()).expect("cannot create the config folder");
            let p = cfg_path();
            std::fs::write(&p, json!({"host": host, "token": tok}).to_string()).expect("cannot save the tunnel");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
            }
            println!("Tunnel saved for {host}.");
            if find_cloudflared().is_none() {
                println!("cloudflared is not installed yet. Run: fleet-agent tunnel install-cloudflared");
            }
            restart_agent();
            println!("Run fleet-qr again and scan the new code so the app learns the address.");
        }
        Some("off") => {
            let _ = std::fs::remove_file(cfg_path());
            restart_agent();
            println!("Tunnel removed.");
        }
        Some("status") | None => match load() {
            Some(c) => {
                println!("Tunnel:      https://{}  (forwards to 127.0.0.1:{WS_PORT})", c.host);
                match find_cloudflared() {
                    Some(p) => println!("cloudflared: {}", p.display()),
                    None => println!("cloudflared: not installed (run: fleet-agent tunnel install-cloudflared)"),
                }
            }
            None => println!("No tunnel set up. See: fleet-agent tunnel set <hostname> <token>"),
        },
        Some("install-cloudflared") => match install_cloudflared() {
            Ok(p) => {
                println!("Installed {}", p.display());
                restart_agent();
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        Some(_) => println!("fleet-agent tunnel set <hostname> <token> | status | off | install-cloudflared"),
    }
}

fn sh(cmd: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = Command::new(cmd).args(args).stderr(Stdio::null()).output().map_err(|_| format!("`{cmd}` is needed for this step but was not found"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(format!("`{cmd}` failed"))
    }
}

/// Downloads the official cloudflared build from GitHub and installs it only if it matches the checksum
/// GitHub publishes for that release asset.
fn install_cloudflared() -> Result<PathBuf, String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => return Err(format!("No cloudflared build is known for {a}. Install it from your package manager.")),
    };
    let want = format!("cloudflared-linux-{arch}");
    let rel: Value = serde_json::from_slice(&sh("curl", &["-fsSL", "-H", "Accept: application/vnd.github+json", "https://api.github.com/repos/cloudflare/cloudflared/releases/latest"])?)
        .map_err(|_| "Could not read the cloudflared release information".to_string())?;
    let asset = rel["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"].as_str() == Some(&want))).ok_or("This cloudflared release has no build for this machine")?;
    let url = asset["browser_download_url"].as_str().ok_or("Missing download address")?;
    let digest = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("GitHub did not publish a checksum for this build, so I will not install it")?.to_string();
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("cloudflared.part");
    println!("Downloading {want}…");
    sh("curl", &["-fsSL", "-o", tmp.to_str().unwrap_or(""), url])?;
    let sum = String::from_utf8_lossy(&sh("sha256sum", &[tmp.to_str().unwrap_or("")])?).split_whitespace().next().unwrap_or("").to_string();
    if !sum.eq_ignore_ascii_case(&digest) {
        let _ = std::fs::remove_file(&tmp);
        return Err("The download does not match its checksum. Nothing was installed.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let dest = dir.join("cloudflared");
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Keeps cloudflared running while a tunnel is configured, and picks up changes to the config.
pub async fn supervise() {
    let mut warned = false;
    loop {
        let Some(cfg) = load() else {
            warned = false;
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        };
        let Some(bin) = find_cloudflared() else {
            if !warned {
                eprintln!("tunnel {} is set up but cloudflared is missing. Run: fleet-agent tunnel install-cloudflared", cfg.host);
                warned = true;
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        };
        eprintln!("starting cloudflared for {}", cfg.host);
        let child = tokio::process::Command::new(bin)
            .args(["tunnel", "--no-autoupdate", "--loglevel", "warn", "run"])
            .env("TUNNEL_TOKEN", &cfg.token)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut c) => {
                let started = std::time::Instant::now();
                let _ = c.wait().await;
                eprintln!("cloudflared stopped after {}s", started.elapsed().as_secs());
                // back off if it keeps dying right away
                tokio::time::sleep(Duration::from_secs(if started.elapsed() < Duration::from_secs(20) { 30 } else { 3 })).await;
            }
            Err(e) => {
                eprintln!("could not start cloudflared: {e}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    }
}
