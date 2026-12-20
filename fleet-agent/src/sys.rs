//! Everything the agent can read or do on the machine besides the screen: stats, processes, files,
//! sound, media, brightness, keep-awake and power. Native where possible (/proc, D-Bus).
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{collections::HashMap, os::unix::fs::MetadataExt, path::PathBuf, sync::Mutex, time::Duration};
use tokio::process::Command;
use zbus::{Connection, OwnedVariant as OwnedValue, Proxy};

type R = Result<Value, String>;

fn e<T: ToString>(x: T) -> String {
    x.to_string()
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn expand(p: &str) -> PathBuf {
    if p.is_empty() || p == "~" {
        home()
    } else if let Some(r) = p.strip_prefix("~/") {
        home().join(r)
    } else {
        PathBuf::from(p)
    }
}

async fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(cmd).args(args).output().await.map_err(|x| format!("{cmd}: {x}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

// ---------- stats ----------

fn cpu_times() -> (u64, u64) {
    let s = std::fs::read_to_string("/proc/stat").unwrap_or_default();
    let v: Vec<u64> = s.lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
    (v.iter().sum(), idle)
}

fn meminfo() -> HashMap<String, u64> {
    let mut m = HashMap::new();
    for l in std::fs::read_to_string("/proc/meminfo").unwrap_or_default().lines() {
        if let Some((k, v)) = l.split_once(':') {
            if let Some(n) = v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()) {
                m.insert(k.to_string(), n * 1024);
            }
        }
    }
    m
}

fn disk(path: &str) -> Option<Value> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let total = s.f_blocks as u64 * s.f_frsize as u64;
    let free = s.f_bavail as u64 * s.f_frsize as u64;
    Some(json!({"path": path, "total": total, "free": free}))
}

fn temperature() -> Option<f64> {
    let mut best: Option<f64> = None;
    let mut consider = |p: std::path::PathBuf| {
        if let Some(t) = std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<f64>().ok()) {
            let c = t / 1000.0;
            if c > 0.0 && c < 150.0 && best.map_or(true, |b| c > b) {
                best = Some(c);
            }
        }
    };
    if let Ok(rd) = std::fs::read_dir("/sys/class/thermal") {
        for d in rd.flatten() {
            if d.file_name().to_string_lossy().starts_with("thermal_zone") {
                consider(d.path().join("temp"));
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
        for d in rd.flatten() {
            for i in 1..=4 {
                consider(d.path().join(format!("temp{i}_input")));
            }
        }
    }
    best
}

/// Real cores (not hyper-threads): distinct (package, core) pairs from /proc/cpuinfo.
fn physical_cores() -> usize {
    let t = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut set = std::collections::HashSet::new();
    let (mut pkg, mut core) = (String::new(), String::new());
    for l in t.lines().chain(std::iter::once("")) {
        if l.trim().is_empty() {
            if !core.is_empty() {
                set.insert((pkg.clone(), core.clone()));
            }
            pkg.clear();
            core.clear();
        } else if let Some((k, v)) = l.split_once(':') {
            match k.trim() {
                "physical id" => pkg = v.trim().into(),
                "core id" => core = v.trim().into(),
                _ => {}
            }
        }
    }
    if set.is_empty() { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) } else { set.len() }
}

fn os_name() -> String {
    for l in std::fs::read_to_string("/etc/os-release").unwrap_or_default().lines() {
        if let Some(v) = l.strip_prefix("PRETTY_NAME=") {
            return v.trim_matches('"').to_string();
        }
    }
    "Linux".into()
}

pub fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "machine".into())
}

pub async fn stats() -> R {
    let a = cpu_times();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let b = cpu_times();
    let (dt, di) = (b.0.saturating_sub(a.0), b.1.saturating_sub(a.1));
    let cpu = if dt == 0 { 0.0 } else { 100.0 * (dt - di) as f64 / dt as f64 };
    let m = meminfo();
    let g = |k: &str| m.get(k).copied().unwrap_or(0);
    let up: f64 = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next().and_then(|x| x.parse().ok())).unwrap_or(0.0);
    let load: Vec<f64> = std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
    let mut battery = Value::Null;
    if let Ok(rd) = std::fs::read_dir("/sys/class/power_supply") {
        for d in rd.flatten() {
            if d.file_name().to_string_lossy().starts_with("BAT") {
                let cap = std::fs::read_to_string(d.path().join("capacity")).ok().and_then(|s| s.trim().parse::<u32>().ok());
                let st = std::fs::read_to_string(d.path().join("status")).unwrap_or_default().trim().to_string();
                battery = json!({"percent": cap, "status": st});
                break;
            }
        }
    }
    let mut disks = vec![];
    for p in ["/", &home().to_string_lossy()] {
        if let Some(d) = disk(p) {
            if !disks.iter().any(|x: &Value| x["total"] == d["total"] && x["free"] == d["free"]) {
                disks.push(d);
            }
        }
    }
    Ok(json!({
        "host": hostname(), "os": os_name(), "cpu": cpu, "cores": physical_cores(), "threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "memTotal": g("MemTotal"), "memFree": g("MemAvailable"), "swapTotal": g("SwapTotal"), "swapFree": g("SwapFree"),
        "uptime": up, "load": load, "temp": temperature(), "battery": battery, "disks": disks,
    }))
}

// ---------- processes ----------

fn user_names() -> HashMap<u32, String> {
    let mut m = HashMap::new();
    for l in std::fs::read_to_string("/etc/passwd").unwrap_or_default().lines() {
        let f: Vec<&str> = l.split(':').collect();
        if f.len() > 2 {
            if let Ok(id) = f[2].parse() {
                m.insert(id, f[0].to_string());
            }
        }
    }
    m
}

fn proc_ticks() -> HashMap<u32, (String, u64, u64, u32)> {
    let mut out = HashMap::new();
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for d in rd.flatten() {
            let Some(pid) = d.file_name().to_string_lossy().parse::<u32>().ok() else { continue };
            let Ok(stat) = std::fs::read_to_string(d.path().join("stat")) else { continue };
            let (Some(a), Some(z)) = (stat.find('('), stat.rfind(')')) else { continue };
            let name = stat[a + 1..z].to_string();
            let f: Vec<&str> = stat[z + 2..].split_whitespace().collect();
            let ticks = f.get(11).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0) + f.get(12).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
            let rss = f.get(21).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0) * page;
            let uid = d.metadata().map(|m| m.uid()).unwrap_or(0);
            out.insert(pid, (name, ticks, rss, uid));
        }
    }
    out
}

pub async fn procs() -> R {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let a = proc_ticks();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let b = proc_ticks();
    let names = user_names();
    let mut v: Vec<Value> = b
        .iter()
        .map(|(pid, (name, t, rss, uid))| {
            let before = a.get(pid).map(|x| x.1).unwrap_or(*t);
            let cpu = (t.saturating_sub(before)) as f64 / hz / 0.4 * 100.0;
            json!({"pid": pid, "name": name, "cpu": cpu, "rss": rss, "user": names.get(uid).cloned().unwrap_or_else(|| uid.to_string()), "mine": *uid == unsafe { libc::getuid() }})
        })
        .collect();
    v.sort_by(|x, y| y["cpu"].as_f64().partial_cmp(&x["cpu"].as_f64()).unwrap_or(std::cmp::Ordering::Equal).then(y["rss"].as_u64().cmp(&x["rss"].as_u64())));
    v.truncate(25);
    Ok(Value::Array(v))
}

pub fn kill(p: &Value) -> R {
    let pid = p["pid"].as_i64().ok_or("pid missing")? as i32;
    if pid <= 1 {
        return Err("Refusing to stop that process".into());
    }
    let sig = if p["force"].as_bool().unwrap_or(false) { libc::SIGKILL } else { libc::SIGTERM };
    if unsafe { libc::kill(pid, sig) } == 0 {
        Ok(json!(true))
    } else {
        Err(e(std::io::Error::last_os_error()))
    }
}

// ---------- files ----------

pub fn fs_list(p: &Value) -> R {
    let path = expand(p["path"].as_str().unwrap_or("~"));
    let path = std::fs::canonicalize(&path).map_err(|x| format!("{}: {x}", path.display()))?;
    let mut items = vec![];
    for d in std::fs::read_dir(&path).map_err(e)?.flatten() {
        let md = d.metadata();
        let target = std::fs::metadata(d.path());
        let is_dir = target.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        items.push(json!({
            "n": d.file_name().to_string_lossy(), "d": is_dir,
            "s": md.as_ref().map(|m| m.len()).unwrap_or(0),
            "m": md.as_ref().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
        }));
    }
    items.sort_by(|a, b| b["d"].as_bool().cmp(&a["d"].as_bool()).then(a["n"].as_str().map(|s| s.to_lowercase()).cmp(&b["n"].as_str().map(|s| s.to_lowercase()))));
    Ok(json!({"path": path.to_string_lossy(), "parent": path.parent().map(|p| p.to_string_lossy().to_string()), "items": items}))
}

pub fn fs_read(p: &Value) -> R {
    use std::io::{Read, Seek, SeekFrom};
    let path = expand(p["path"].as_str().ok_or("path missing")?);
    let off = p["offset"].as_u64().unwrap_or(0);
    let len = p["len"].as_u64().unwrap_or(256 * 1024).min(1024 * 1024) as usize;
    // only ordinary files: opening a pipe or a device would hang or never end
    if !std::fs::metadata(&path).map_err(e)?.is_file() {
        return Err("That is not an ordinary file, so it cannot be downloaded".into());
    }
    let mut f = std::fs::File::open(&path).map_err(e)?;
    let size = f.metadata().map_err(e)?.len();
    f.seek(SeekFrom::Start(off)).map_err(e)?;
    let mut buf = vec![0u8; len];
    let n = f.read(&mut buf).map_err(e)?;
    Ok(json!({"size": size, "data": B64.encode(&buf[..n]), "eof": off + n as u64 >= size}))
}

pub fn fs_write(p: &Value) -> R {
    use std::io::{Seek, SeekFrom, Write};
    let path = expand(p["path"].as_str().ok_or("path missing")?);
    let data = B64.decode(p["data"].as_str().unwrap_or("")).map_err(e)?;
    let off = p["offset"].as_u64().unwrap_or(0);
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(off == 0).open(&path).map_err(e)?;
    f.seek(SeekFrom::Start(off)).map_err(e)?;
    f.write_all(&data).map_err(e)?;
    Ok(json!(true))
}

pub fn fs_op(method: &str, p: &Value) -> R {
    let path = expand(p["path"].as_str().ok_or("path missing")?);
    match method {
        "fs.mkdir" => std::fs::create_dir_all(&path).map_err(e)?,
        "fs.rm" => {
            let md = std::fs::symlink_metadata(&path).map_err(e)?;
            if md.is_dir() {
                if p["recursive"].as_bool().unwrap_or(false) { std::fs::remove_dir_all(&path) } else { std::fs::remove_dir(&path) }.map_err(e)?
            } else {
                std::fs::remove_file(&path).map_err(e)?
            }
        }
        "fs.rename" => std::fs::rename(&path, expand(p["to"].as_str().ok_or("target missing")?)).map_err(e)?,
        _ => return Err("unknown file action".into()),
    }
    Ok(json!(true))
}

// ---------- sound ----------

fn parse_vol(s: &str) -> (Option<u32>, bool) {
    let muted = s.contains("MUTED");
    let pct = s.split_whitespace().find_map(|w| w.strip_suffix('%').and_then(|n| n.parse::<u32>().ok())).or_else(|| {
        s.split_whitespace().find_map(|w| w.parse::<f64>().ok()).map(|f| (f * 100.0).round() as u32)
    });
    (pct, muted)
}

pub async fn audio_get() -> R {
    if let Ok(s) = run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).await {
        let (v, m) = parse_vol(&s);
        return Ok(json!({"volume": v, "muted": m}));
    }
    let v = run("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]).await.map_err(|_| "No sound system found (needs PipeWire or PulseAudio)".to_string())?;
    let m = run("pactl", &["get-sink-mute", "@DEFAULT_SINK@"]).await.unwrap_or_default();
    Ok(json!({"volume": parse_vol(&v).0, "muted": m.contains("yes")}))
}

pub async fn audio_set(p: &Value) -> R {
    let wp = run("wpctl", &["status"]).await.is_ok();
    if let Some(v) = p["volume"].as_f64() {
        let v = v.clamp(0.0, 100.0);
        if wp { run("wpctl", &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &format!("{:.2}", v / 100.0)]).await? } else { run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", v as u32)]).await? };
    }
    if let Some(d) = p["delta"].as_f64() {
        let s = format!("{}%{}", d.abs() as u32, if d >= 0.0 { "+" } else { "-" });
        if wp { run("wpctl", &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &s]).await? } else { run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &format!("{}{}%", if d >= 0.0 { "+" } else { "-" }, d.abs() as u32)]).await? };
    }
    if let Some(m) = p.get("mute") {
        let arg = match m.as_bool() { Some(true) => "1", Some(false) => "0", None => "toggle" };
        if wp { run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", arg]).await? } else { run("pactl", &["set-sink-mute", "@DEFAULT_SINK@", if arg == "1" { "1" } else if arg == "0" { "0" } else { "toggle" }]).await? };
    }
    audio_get().await
}

// ---------- brightness (GNOME settings daemon) ----------

async fn screen_proxy(c: &Connection) -> Result<Proxy<'static>, String> {
    Proxy::new(c, "org.gnome.SettingsDaemon.Power", "/org/gnome/SettingsDaemon/Power", "org.gnome.SettingsDaemon.Power.Screen").await.map_err(e)
}

pub async fn brightness_get() -> R {
    let c = Connection::session().await.map_err(e)?;
    let p = screen_proxy(&c).await?;
    let v: i32 = p.get_property("Brightness").await.map_err(|_| "This machine has no adjustable screen backlight".to_string())?;
    if v < 0 {
        return Err("This machine has no adjustable screen backlight".into());
    }
    Ok(json!({"percent": v}))
}

pub async fn brightness_set(p: &Value) -> R {
    let c = Connection::session().await.map_err(e)?;
    let px = screen_proxy(&c).await?;
    let cur: i32 = px.get_property("Brightness").await.map_err(|_| "This machine has no adjustable screen backlight".to_string())?;
    if cur < 0 {
        return Err("This machine has no adjustable screen backlight".into());
    }
    let target = if let Some(v) = p["percent"].as_i64() { v as i32 } else { cur + p["delta"].as_i64().unwrap_or(0) as i32 }.clamp(1, 100);
    px.set_property("Brightness", target).await.map_err(|x| e(x))?;
    Ok(json!({"percent": target}))
}

// ---------- media (MPRIS) ----------

async fn players(c: &Connection) -> Result<Vec<String>, String> {
    let dbus = zbus::fdo::DBusProxy::new(c).await.map_err(e)?;
    Ok(dbus.list_names().await.map_err(e)?.into_iter().map(|n| n.to_string()).filter(|n| n.starts_with("org.mpris.MediaPlayer2.")).collect())
}

async fn player(c: &Connection, name: &str) -> Result<Proxy<'static>, String> {
    Proxy::new(c, name.to_string(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player").await.map_err(e)
}

pub async fn media_get() -> R {
    let c = Connection::session().await.map_err(e)?;
    let mut out = vec![];
    for n in players(&c).await? {
        let Ok(p) = player(&c, &n).await else { continue };
        let status: String = p.get_property("PlaybackStatus").await.unwrap_or_default();
        let md: HashMap<String, OwnedValue> = p.get_property("Metadata").await.unwrap_or_default();
        let title = md.get("xesam:title").and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default();
        let artist = md.get("xesam:artist").and_then(|v| Vec::<String>::try_from(v.clone()).ok()).map(|a| a.join(", ")).unwrap_or_default();
        out.push(json!({"name": n, "app": n.trim_start_matches("org.mpris.MediaPlayer2.").split('.').next().unwrap_or(""), "status": status, "title": title, "artist": artist}));
    }
    Ok(Value::Array(out))
}

pub async fn media_cmd(p: &Value) -> R {
    let c = Connection::session().await.map_err(e)?;
    let list = players(&c).await?;
    let name = match p["player"].as_str() {
        Some(n) => n.to_string(),
        None => {
            let mut pick = list.first().cloned();
            for n in &list {
                if let Ok(px) = player(&c, n).await {
                    if px.get_property::<String>("PlaybackStatus").await.unwrap_or_default() == "Playing" {
                        pick = Some(n.clone());
                        break;
                    }
                }
            }
            pick.ok_or("Nothing is playing. Open a media player on that machine first.")?
        }
    };
    let method = match p["cmd"].as_str().unwrap_or("") {
        "playpause" => "PlayPause",
        "next" => "Next",
        "previous" => "Previous",
        "play" => "Play",
        "pause" => "Pause",
        _ => return Err("unknown media command".into()),
    };
    player(&c, &name).await?.call_method(method, &()).await.map_err(e)?;
    media_get().await
}

// ---------- keep awake ----------

struct Hold {
    _fd: zbus::OwnedFd,
    cookie: Option<u32>,
}

static AWAKE: Mutex<Option<Hold>> = Mutex::new(None);

pub fn awake_get() -> R {
    Ok(json!({"on": AWAKE.lock().unwrap().is_some()}))
}

pub async fn awake_set(on: bool) -> R {
    if !on {
        let h = AWAKE.lock().unwrap().take();
        if let Some(Hold { cookie: Some(ck), .. }) = h {
            if let Ok(c) = Connection::session().await {
                if let Ok(p) = Proxy::new(&c, "org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager").await {
                    let _ = p.call_method("Uninhibit", &(ck,)).await;
                }
            }
        }
        return awake_get();
    }
    if AWAKE.lock().unwrap().is_some() {
        return awake_get();
    }
    let sys = Connection::system().await.map_err(e)?;
    let login = Proxy::new(&sys, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await.map_err(e)?;
    let fd: zbus::OwnedFd = login
        .call("Inhibit", &("idle:sleep", "Fleet", "Kept awake from the Fleet app", "block"))
        .await
        .map_err(|x| format!("Could not keep the machine awake: {x}"))?;
    // also stop the screen from blanking (GNOME)
    let mut cookie = None;
    if let Ok(c) = Connection::session().await {
        if let Ok(p) = Proxy::new(&c, "org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager").await {
            cookie = p.call::<_, _, u32>("Inhibit", &("fleet-agent", 0u32, "Kept awake from the Fleet app", 12u32)).await.ok();
        }
    }
    *AWAKE.lock().unwrap() = Some(Hold { _fd: fd, cookie });
    awake_get()
}

// ---------- power ----------

pub async fn power_can() -> R {
    let sys = Connection::system().await.map_err(e)?;
    let login = Proxy::new(&sys, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await.map_err(e)?;
    let mut m = serde_json::Map::new();
    for (k, call) in [("shutdown", "CanPowerOff"), ("restart", "CanReboot"), ("sleep", "CanSuspend")] {
        let v: String = login.call(call, &()).await.unwrap_or_else(|_| "no".into());
        m.insert(k.into(), json!(v));
    }
    m.insert("lock".into(), json!("yes"));
    Ok(Value::Object(m))
}

pub async fn power(action: &str) -> R {
    let sys = Connection::system().await;
    let login = match &sys {
        Ok(c) => Proxy::new(c, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await.ok(),
        Err(_) => None,
    };
    let session = Connection::session().await.ok();
    match action {
        "lock" => {
            if let Some(c) = &session {
                if let Ok(p) = Proxy::new(c, "org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver").await {
                    if p.call_method("Lock", &()).await.is_ok() {
                        return Ok(json!(true));
                    }
                }
            }
            login.ok_or("No way to lock the screen here")?.call_method("LockSessions", &()).await.map_err(e)?;
        }
        "sleep" => {
            login.ok_or("Power control is not available")?.call_method("Suspend", &(false,)).await.map_err(|x| format!("Could not sleep: {x}"))?;
        }
        "restart" | "shutdown" => {
            let (m, gm) = if action == "restart" { ("Reboot", "Reboot") } else { ("PowerOff", "Shutdown") };
            let mut res = Err("Power control is not available".to_string());
            if let Some(l) = &login {
                res = l.call_method(m, &(false,)).await.map(|_| ()).map_err(|x| x.to_string());
            }
            if res.is_err() {
                if let Some(c) = &session {
                    if let Ok(p) = Proxy::new(c, "org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager").await {
                        res = p.call_method(gm, &()).await.map(|_| ()).map_err(|x| x.to_string());
                    }
                }
            }
            res.map_err(|x| format!("Could not {action}: {x}"))?;
        }
        _ => return Err("unknown power action".into()),
    }
    Ok(json!(true))
}
