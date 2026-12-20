//! Fleet Agent: the small service on a machine that the Fleet app talks to.
//!   fleet-agent run              start the service (normally started by systemd)
//!   fleet-agent qr               show the pairing QR code (also available as `fleet-qr`)
//!   fleet-agent install-service  install and start it as a systemd user service
//!   fleet-agent uninstall-service
//!   fleet-agent reset-key        make a new key (every paired phone must scan again)
mod qr;
#[cfg(not(target_os = "macos"))]
mod screen;
#[cfg(target_os = "macos")]
#[path = "screen_mac.rs"]
mod screen;
mod server;
#[cfg(not(target_os = "macos"))]
mod sys;
#[cfg(target_os = "macos")]
#[path = "sys_mac.rs"]
mod sys;

pub mod key {
    use fleet_proto::{key_from_string, key_to_string, Key};
    use std::{io, path::PathBuf};

    fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
        base.join("fleet-agent").join("key")
    }

    pub fn load_or_create() -> io::Result<Key> {
        let p = path();
        if let Some(k) = std::fs::read_to_string(&p).ok().and_then(|s| key_from_string(&s)) {
            return Ok(k);
        }
        create()
    }

    pub fn create() -> io::Result<Key> {
        let p = path();
        let mut k = [0u8; 32];
        getrandom::getrandom(&mut k).map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        use std::os::unix::fs::OpenOptionsExt;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p)?;
        f.write_all(key_to_string(&k).as_bytes())?;
        Ok(k)
    }
}

const HELP: &str = "Fleet Agent
  fleet-agent run               start the service
  fleet-agent qr [options]      show the QR code that adds this machine to Fleet (same as fleet-qr)
  fleet-agent install-service   install and start it as a systemd user service
  fleet-agent uninstall-service stop and remove it
  fleet-agent reset-key         make a new pairing key (phones must scan again)
  fleet-agent --version

Away from home, reach this machine over Tailscale: install Tailscale on it and on your phone,
then run fleet-qr again so the code carries the Tailscale address.";

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn systemctl(args: &[&str]) -> bool {
    std::process::Command::new("systemctl").arg("--user").args(args).status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(target_os = "macos")]
const LAUNCHD_LABEL: &str = "com.c8.fleet-agent";

#[cfg(target_os = "macos")]
fn launchd_target() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> bool {
    std::process::Command::new("/bin/launchctl").args(args).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn plist_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist"))
}

/// Restarts the background service so it picks up new settings.
pub fn svc_restart() {
    #[cfg(target_os = "macos")]
    {
        launchctl(&["kickstart", "-k", &format!("{}/{LAUNCHD_LABEL}", launchd_target())]);
    }
    #[cfg(not(target_os = "macos"))]
    {
        systemctl(&["restart", "fleet-agent"]);
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn unit_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("systemd/user/fleet-agent.service")
}

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let prog = std::path::Path::new(&args[0]).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let rest: Vec<String> = args.drain(1..).collect();
    if prog == "fleet-qr" {
        return qr::run(rest);
    }
    match rest.first().map(|s| s.as_str()) {
        Some("run") => {
            let key = key::load_or_create().expect("could not create the agent key");
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
            if let Err(e) = rt.block_on(server::serve(key)) {
                eprintln!("fleet-agent: {e} (is another agent already running?)");
                std::process::exit(1);
            }
        }
        Some("qr") => qr::run(rest[1..].to_vec()),
        Some("reset-key") => {
            key::create().expect("could not write the key");
            println!("New key created. Restart the agent and scan the QR code again on each phone.");
            svc_restart();
        }
        #[cfg(target_os = "macos")]
        Some("install-service") => {
            // A LaunchAgent: runs in the logged-in user's session (it needs the screen), restarts if it stops.
            let exe = std::env::current_exe().expect("cannot find myself");
            let p = plist_path();
            std::fs::create_dir_all(p.parent().unwrap()).expect("cannot create ~/Library/LaunchAgents");
            let log = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Logs/fleet-agent.log");
            let plist = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{LAUNCHD_LABEL}</string>\n<key>ProgramArguments</key><array><string>{}</string><string>run</string></array>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><true/>\n<key>ProcessType</key><string>Interactive</string>\n<key>StandardErrorPath</key><string>{}</string>\n</dict></plist>\n",
                exe.display(),
                log.display()
            );
            std::fs::write(&p, plist).expect("cannot write the LaunchAgent");
            let _ = key::load_or_create();
            let t = launchd_target();
            launchctl(&["bootout", &format!("{t}/{LAUNCHD_LABEL}")]);
            if launchctl(&["bootstrap", &t, &p.to_string_lossy()]) {
                println!("Fleet Agent is running. Run fleet-qr to add this Mac to Fleet.");
                println!("The first time you share the screen, allow fleet-agent under Screen Recording and Accessibility in System Settings.");
            } else {
                eprintln!("Could not start it with launchd (is someone logged in to this Mac's desktop?). Log in on the Mac, then run this again.");
                std::process::exit(1);
            }
        }
        #[cfg(target_os = "macos")]
        Some("uninstall-service") => {
            launchctl(&["bootout", &format!("{}/{LAUNCHD_LABEL}", launchd_target())]);
            let _ = std::fs::remove_file(plist_path());
            println!("Fleet Agent removed. Its key is kept in ~/.config/fleet-agent.");
        }
        #[cfg(not(target_os = "macos"))]
        Some("install-service") => {
            let exe = std::env::current_exe().expect("cannot find myself");
            let p = unit_path();
            std::fs::create_dir_all(p.parent().unwrap()).expect("cannot create the systemd folder");
            let unit = format!(
                "[Unit]\nDescription=Fleet Agent\nAfter=network-online.target\n\n[Service]\nExecStart={} run\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n",
                exe.display()
            );
            std::fs::write(&p, unit).expect("cannot write the service file");
            let _ = key::load_or_create();
            let ok = systemctl(&["daemon-reload"]) && systemctl(&["enable", "--now", "fleet-agent"]) && systemctl(&["restart", "fleet-agent"]); // restart, so an update runs the new program
            // lets the agent run without anyone logged in (servers); harmless to fail
            let _ = std::process::Command::new("loginctl").arg("enable-linger").status();
            if ok {
                println!("Fleet Agent is running. Run fleet-qr to add this machine to Fleet.");
            } else {
                eprintln!("Could not start it with systemd. Run `fleet-agent run` in a terminal instead.");
                std::process::exit(1);
            }
        }
        #[cfg(not(target_os = "macos"))]
        Some("uninstall-service") => {
            systemctl(&["disable", "--now", "fleet-agent"]);
            let _ = std::fs::remove_file(unit_path());
            systemctl(&["daemon-reload"]);
            println!("Fleet Agent removed. Its key is kept in ~/.config/fleet-agent.");
        }
        Some("--version") | Some("-V") => println!("fleet-agent {}", env!("CARGO_PKG_VERSION")),
        _ => println!("{HELP}"),
    }
}
