//! Remote access through the Fleet relay, with nothing to set up: the agent connects out to the relay
//! (see fleet-proto/src/relay.rs) and the Fleet app finds it there with an id derived from the pairing key.
//! Everything between app and agent stays end-to-end encrypted, so the relay only sees ciphertext.
//!
//!   fleet-agent relay status
//!   fleet-agent relay off | on        stop or resume using the relay
//!   fleet-agent relay set <url>       use your own relay instead of the built-in one
//!   fleet-agent relay reset           back to the built-in relay
use serde_json::{json, Value};
use std::{path::PathBuf, process::Command, time::Duration};

fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("fleet-agent/relay.json")
}

fn read() -> Value {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}))
}

fn write(v: &Value) {
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    std::fs::write(&p, v.to_string()).expect("cannot save the relay settings");
}

pub fn enabled() -> bool {
    read()["enabled"].as_bool().unwrap_or(true)
}

/// The relay in use: your own if you set one, otherwise the one built into this release.
pub fn url() -> Option<String> {
    read()["url"].as_str().filter(|u| !u.is_empty()).map(str::to_string).or_else(fleet_proto::default_relay)
}

/// Only a custom relay goes into the QR code; the built-in one is already known to the app.
pub fn custom_url() -> Option<String> {
    read()["url"].as_str().filter(|u| !u.is_empty()).map(str::to_string)
}

fn restart_agent() {
    let _ = Command::new("systemctl").args(["--user", "restart", "fleet-agent"]).stderr(std::process::Stdio::null()).status();
}

pub fn cli(args: &[String]) {
    let mut v = read();
    match args.first().map(|s| s.as_str()) {
        Some("off") => {
            v["enabled"] = json!(false);
            write(&v);
            restart_agent();
            println!("The relay is off. This machine can only be reached directly or through your own tunnel.");
        }
        Some("on") => {
            v["enabled"] = json!(true);
            write(&v);
            restart_agent();
            println!("The relay is on.");
        }
        Some("set") => {
            let u = args.get(1).map(|s| s.trim().to_string()).unwrap_or_default();
            if !(u.starts_with("wss://") || u.starts_with("https://") || u.starts_with("ws://") || u.starts_with("http://")) {
                eprintln!("Give the relay's address, for example: fleet-agent relay set wss://relay.example.com");
                std::process::exit(2);
            }
            v["url"] = json!(u);
            write(&v);
            restart_agent();
            println!("Using the relay at {u}. Run fleet-qr again and scan the new code so your phone uses it too.");
        }
        Some("reset") => {
            v.as_object_mut().map(|o| o.remove("url"));
            write(&v);
            restart_agent();
            println!("Back to the built-in relay.");
        }
        _ => {
            match url() {
                Some(u) => println!("Relay:  {u}{}", if custom_url().is_some() { "  (your own)" } else { "  (built in)" }),
                None => println!("Relay:  none built into this release. Set one with: fleet-agent relay set <url>"),
            }
            println!("Status: {}", if enabled() { "on" } else { "off" });
        }
    }
}

/// Keeps the agent connected to the relay, reconnecting with a pause that grows while it keeps failing.
pub async fn supervise(key: fleet_proto::Key) {
    let mut wait = 5u64;
    let mut warned = false;
    loop {
        let Some(url) = url().filter(|_| enabled()) else {
            tokio::time::sleep(Duration::from_secs(15)).await;
            continue;
        };
        if !warned {
            eprintln!("connecting to the relay at {url}");
            warned = true;
        }
        let started = std::time::Instant::now();
        let r = fleet_proto::serve_relay(&url, key, |tx, rx| async move {
            eprintln!("paired app connected through the relay");
            crate::server::handle(tx, rx).await;
            eprintln!("relay app disconnected");
        })
        .await;
        if let Err(e) = r {
            if started.elapsed() > Duration::from_secs(60) {
                wait = 5;
            }
            eprintln!("relay: {e}; retrying in {wait}s");
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(120);
    }
}
