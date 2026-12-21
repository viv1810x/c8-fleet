// Fleet Agent: the small service on a machine that the Fleet app talks to.
//   fleet-agent run              start the service (normally started by systemd, launchd or Windows sign-in)
//   fleet-agent qr               show the pairing QR code (also available as `fleet-qr`)
//   fleet-agent install-service  install and start it in the background
//   fleet-agent uninstall-service
//   fleet-agent reset-key        make a new key (every paired phone must scan again)
// (Plain comments on purpose: agentw.rs includes this file to build the windowless Windows copy.)
mod qr;
#[cfg(all(not(any(target_os = "macos", windows)), not(feature = "fake-screen")))]
mod screen;
#[cfg(all(target_os = "macos", not(feature = "fake-screen")))]
#[path = "screen_mac.rs"]
mod screen;
#[cfg(all(windows, not(feature = "fake-screen")))]
#[path = "screen_win.rs"]
mod screen;
// a pretend screen for tests (see screen_fake.rs); never in a release
#[cfg(feature = "fake-screen")]
#[path = "screen_fake.rs"]
mod screen;
mod server;
#[cfg(not(any(target_os = "macos", windows)))]
mod sys;
#[cfg(target_os = "macos")]
#[path = "sys_mac.rs"]
mod sys;
#[cfg(windows)]
#[path = "sys_win.rs"]
mod sys;

/// Where the agent keeps its key (and, on Windows, its log).
pub fn config_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("fleet-agent")
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")).join("fleet-agent")
    }
}

pub mod key {
    use fleet_proto::{key_from_string, key_to_string, Key};
    use std::{io, path::PathBuf};

    fn path() -> PathBuf {
        crate::config_dir().join("key")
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
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600); // on Windows the folder is already private to the user
        }
        let mut f = o.open(&p)?;
        f.write_all(key_to_string(&k).as_bytes())?;
        Ok(k)
    }
}

const HELP: &str = "Fleet Agent
  fleet-agent run               start the service
  fleet-agent qr [options]      show the QR code that adds this machine to Fleet (same as fleet-qr)
  fleet-agent install-service   install it so it starts by itself, and start it now
  fleet-agent uninstall-service stop and remove it
  fleet-agent reset-key         make a new pairing key (phones must scan again)
  fleet-agent --version

Away from home, reach this machine over Tailscale: install Tailscale on it and on your phone,
then run fleet-qr again so the code carries the Tailscale address.";

#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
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
    #[cfg(windows)]
    {
        win::stop_background();
        let _ = win::start_background();
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        systemctl(&["restart", "fleet-agent"]);
    }
}

/// Windows: the agent runs in the signed-in user's session (it needs their screen), started at sign-in
/// from the user's own "Run" list. No administrator rights are needed for that; only the firewall
/// rule that lets phones reach it needs them.
#[cfg(windows)]
mod win {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};

    const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const RUN_NAME: PCWSTR = w!("Fleet Agent");
    const RULE: &str = "Fleet Agent";

    /// The copy of the program without a console window, next to this one (or this one, if it is missing).
    pub fn background_exe() -> PathBuf {
        let me = std::env::current_exe().expect("cannot find myself");
        let w = me.with_file_name("fleet-agentw.exe");
        if w.exists() { w } else { me }
    }

    pub fn autostart(on: bool) -> bool {
        unsafe {
            if on {
                let cmd: Vec<u16> = format!("\"{}\" run", background_exe().display()).encode_utf16().chain(std::iter::once(0)).collect();
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(cmd.as_ptr() as *const _), (cmd.len() * 2) as u32).is_ok()
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).is_ok()
            }
        }
    }

    /// Stops the agent running in the background (not this process).
    pub fn stop_background() {
        let me = format!("PID ne {}", std::process::id());
        for name in ["fleet-agentw.exe", "fleet-agent.exe"] {
            let _ = crate::sys::quiet("taskkill.exe").args(["/F", "/IM", name, "/FI", &me]).output();
        }
        std::thread::sleep(std::time::Duration::from_millis(400)); // let Windows free the port
    }

    pub fn start_background() -> std::io::Result<()> {
        // its own process group and no console: closing this terminal must not take it down
        std::process::Command::new(background_exe())
            .arg("run")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000 | 0x0000_0200)
            .spawn()
            .map(|_| ())
    }

    /// `args` is passed exactly as written (netsh wants name="A B", not "name=A B").
    fn netsh(args: &str) -> bool {
        crate::sys::quiet("netsh.exe").raw_arg(format!("advfirewall firewall {args}")).output().map(|o| o.status.success()).unwrap_or(false)
    }

    /// Adds (or removes) the Windows Firewall rule for the agent's port. Needs administrator rights;
    /// false when this process does not have them.
    pub fn firewall(allow: bool) -> bool {
        let delete = format!("delete rule name=\"{RULE}\"");
        if !allow {
            return netsh(&delete);
        }
        netsh(&delete); // no duplicates when installing again
        netsh(&format!("add rule name=\"{RULE}\" dir=in action=allow program=\"{}\" protocol=TCP localport={} profile=any", background_exe().display(), fleet_proto::PORT))
    }

    /// The same, asking Windows for administrator rights first (the "Do you want to allow" prompt).
    pub fn firewall_elevated(allow: bool) -> bool {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let me: Vec<u16> = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default().encode_utf16().chain(std::iter::once(0)).collect();
        let arg = if allow { w!("firewall-allow") } else { w!("firewall-remove") };
        let r = unsafe { ShellExecuteW(None, w!("runas"), PCWSTR(me.as_ptr()), arg, PCWSTR::null(), SW_HIDE) };
        r.0 as usize > 32
    }

    pub fn has_rule() -> bool {
        netsh(&format!("show rule name=\"{RULE}\""))
    }

    /// A background copy has no console: send what it would print to a small log file instead.
    pub fn log_to_file() {
        use std::os::windows::io::IntoRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Console::{GetConsoleWindow, SetStdHandle, STD_ERROR_HANDLE};
        if !unsafe { GetConsoleWindow() }.0.is_null() {
            return; // started in a terminal: messages go there
        }
        let dir = crate::config_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("agent.log");
        let big = std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false);
        if let Ok(f) = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(&path) {
            unsafe {
                let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE(f.into_raw_handle() as _));
            }
        }
    }

    /// Before anything asks Windows about the screen: work in real pixels, not scaled ones.
    pub fn real_pixels() {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    /// Lets an old-style console show the colours the QR code is drawn with.
    pub fn console_colours() {
        use windows::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE};
        unsafe {
            if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
                let mut mode = CONSOLE_MODE(0);
                if GetConsoleMode(h, &mut mode).is_ok() {
                    let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }
}

#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
fn unit_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("systemd/user/fleet-agent.service")
}

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // file_stem: on Windows the program is called fleet-qr.exe
    let prog = std::path::Path::new(&args[0]).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let rest: Vec<String> = args.drain(1..).collect();
    #[cfg(windows)]
    win::console_colours();
    if prog == "fleet-qr" {
        return qr::run(rest);
    }
    match rest.first().map(|s| s.as_str()) {
        Some("run") => {
            #[cfg(windows)]
            {
                win::log_to_file();
                win::real_pixels();
            }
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
        #[cfg(windows)]
        Some("install-service") => {
            let _ = key::load_or_create();
            if !win::autostart(true) {
                eprintln!("Could not add Fleet Agent to the programs Windows starts when you sign in.");
                std::process::exit(1);
            }
            win::stop_background(); // an update: stop the old one first
            // Phones reach the agent through Windows Firewall; that rule needs administrator rights.
            let mut open = win::firewall(true);
            if !open && !rest.iter().any(|a| a == "--no-firewall") {
                println!("Windows will ask for permission to let Fleet through the firewall. Choose Yes.");
                if win::firewall_elevated(true) {
                    for _ in 0..40 {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        if win::has_rule() { open = true; break; }
                    }
                }
            }
            if let Err(e) = win::start_background() {
                eprintln!("Could not start Fleet Agent: {e}");
                std::process::exit(1);
            }
            println!("Fleet Agent is running, and starts by itself when you sign in. Run fleet-qr to add this PC to Fleet.");
            if !open {
                println!("The firewall was not opened, so phones may not reach this PC yet. To open it, run this in a terminal started as administrator:  fleet-agent firewall-allow");
            }
        }
        #[cfg(windows)]
        Some("uninstall-service") => {
            win::autostart(false);
            win::stop_background();
            if win::has_rule() && !win::firewall(false) {
                win::firewall_elevated(false);
            }
            println!("Fleet Agent removed. Its key is kept in {}.", config_dir().display());
        }
        #[cfg(windows)]
        Some("firewall-allow") => {
            if !win::firewall(true) {
                eprintln!("That needs a terminal started as administrator.");
                std::process::exit(1);
            }
        }
        // how long each step of making a screen picture takes on this PC (for finding out why it is slow)
        #[cfg(windows)]
        Some("bench") => {
            win::real_pixels();
            screen::bench();
        }
        #[cfg(windows)]
        Some("firewall-remove") => {
            win::firewall(false);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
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
        #[cfg(not(any(target_os = "macos", windows)))]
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
