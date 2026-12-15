//! Desktop-side phone control: finds (or installs, checksum-verified) the screen tools, and sends quick actions over adb.
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn tools_dir() -> PathBuf {
    home().join(".local/opt/scrcpy")
}

/// The system adb if there is one (so we never fight with its server), else the one that comes with scrcpy.
pub fn adb_path() -> String {
    for p in ["/usr/bin/adb", "/usr/local/bin/adb"] {
        if std::path::Path::new(p).exists() {
            return p.to_string();
        }
    }
    let mine = tools_dir().join("adb");
    if mine.exists() {
        return mine.to_string_lossy().to_string();
    }
    "adb".to_string()
}

fn have(cmd: &str) -> bool {
    Command::new(cmd).arg("version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn scrcpy_ok() -> bool {
    tools_dir().join("scrcpy").exists() || Command::new("scrcpy").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[tauri::command]
pub fn phone_tools() -> Value {
    json!({ "adb": std::path::Path::new(&adb_path()).is_absolute() && std::path::Path::new(&adb_path()).exists() || have("adb"), "scrcpy": scrcpy_ok() })
}

fn sh(cmd: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = Command::new(cmd).args(args).stderr(Stdio::null()).output().map_err(|_| format!("`{cmd}` is needed for this step but was not found"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(format!("`{cmd}` failed"))
    }
}

/// Downloads the official scrcpy build (screen mirroring, and a matching adb) from GitHub, but only installs it
/// if it matches the checksum GitHub publishes for that file.
#[tauri::command]
pub async fn install_phone_tools() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x86_64",
            "aarch64" => "aarch64",
            a => return Err(format!("No screen tools build is known for {a}. Install scrcpy with your package manager.")),
        };
        let rel: Value = serde_json::from_slice(&sh("curl", &["-fsSL", "-H", "Accept: application/vnd.github+json", "https://api.github.com/repos/Genymobile/scrcpy/releases/latest"])?)
            .map_err(|_| "Could not read the scrcpy release information".to_string())?;
        let prefix = format!("scrcpy-linux-{arch}-");
        let asset = rel["assets"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["name"].as_str().map(|n| n.starts_with(&prefix) && n.ends_with(".tar.gz")).unwrap_or(false)))
            .ok_or("This release has no build for this computer")?;
        let url = asset["browser_download_url"].as_str().ok_or("Missing download address")?;
        let digest = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("GitHub did not publish a checksum for this build, so I will not install it")?.to_string();
        let dir = tools_dir();
        let parent = dir.parent().ok_or("bad folder")?.to_path_buf();
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let tmp = parent.join("scrcpy-download.tar.gz");
        sh("curl", &["-fsSL", "-o", tmp.to_str().unwrap_or(""), url])?;
        let sum = String::from_utf8_lossy(&sh("sha256sum", &[tmp.to_str().unwrap_or("")])?).split_whitespace().next().unwrap_or("").to_string();
        if !sum.eq_ignore_ascii_case(&digest) {
            let _ = std::fs::remove_file(&tmp);
            return Err("The download does not match its checksum. Nothing was installed.".into());
        }
        let stage = parent.join("scrcpy-new");
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        sh("tar", &["-xzf", tmp.to_str().unwrap_or(""), "-C", stage.to_str().unwrap_or(""), "--strip-components=1"])?;
        let _ = std::fs::remove_file(&tmp);
        if !stage.join("scrcpy").exists() {
            let _ = std::fs::remove_dir_all(&stage);
            return Err("The download did not contain scrcpy".into());
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&stage, &dir).map_err(|e| e.to_string())?;
        Ok(format!("Installed to {}", dir.display()))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn serial_ok(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || ".:-_".contains(c))
}

fn adb(serial: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut a = vec!["-s", serial];
    a.extend_from_slice(args);
    let o = Command::new(adb_path()).args(&a).output().map_err(|e| format!("Could not run adb: {e}"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// Model and battery, for the status line.
#[tauri::command]
pub async fn phone_info(serial: String) -> Result<Value, String> {
    if !serial_ok(&serial) {
        return Err("Bad address".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let model = String::from_utf8_lossy(&adb(&serial, &["shell", "getprop", "ro.product.model"])?).trim().to_string();
        let bat = String::from_utf8_lossy(&adb(&serial, &["shell", "dumpsys", "battery"])?).to_string();
        let level = bat.lines().find_map(|l| l.trim().strip_prefix("level:").and_then(|v| v.trim().parse::<u32>().ok()));
        let charging = bat.lines().any(|l| l.trim().starts_with("status:") && l.contains('2'));
        Ok(json!({ "model": model, "battery": level, "charging": charging }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Quick actions on the phone: Back, Home, volume, a screenshot, typing text, and so on.
#[tauri::command]
pub async fn phone_do(serial: String, action: String, arg: Option<String>) -> Result<String, String> {
    if !serial_ok(&serial) {
        return Err("Bad address".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let key = |code: &str| adb(&serial, &["shell", "input", "keyevent", code]).map(|_| String::new());
        match action.as_str() {
            "home" => key("3"),
            "back" => key("4"),
            "recents" => key("187"),
            "power" => key("26"),
            "wake" => key("224"),
            "vol_up" => key("24"),
            "vol_down" => key("25"),
            "mute" => key("164"),
            "play_pause" => key("85"),
            "next" => key("87"),
            "previous" => key("88"),
            "enter" => key("66"),
            "backspace" => key("67"),
            "notifications" => adb(&serial, &["shell", "cmd", "statusbar", "expand-notifications"]).map(|_| String::new()),
            "text" => {
                let t = arg.unwrap_or_default();
                if t.is_empty() || !t.chars().all(|c| (' '..='~').contains(&c)) {
                    return Err("Only plain letters, numbers and symbols can be typed this way".into());
                }
                let quoted = t.replace('\'', "'\\''").replace(' ', "%s");
                adb(&serial, &["shell", &format!("input text '{quoted}'")]).map(|_| String::new())
            }
            "screenshot" => {
                let png = adb(&serial, &["exec-out", "screencap", "-p"])?;
                let dir = home().join("Pictures/Fleet");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let name = format!("phone-{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
                let path = dir.join(name);
                std::fs::write(&path, png).map_err(|e| e.to_string())?;
                Ok(path.to_string_lossy().to_string())
            }
            _ => Err("Unknown action".into()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
