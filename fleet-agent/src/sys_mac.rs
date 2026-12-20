//! macOS version of sys.rs: stats, processes, files, sound, keep-awake and power.
//! Uses the system's own command-line tools (sysctl, vm_stat, ps, osascript, pmset, caffeinate)
//! so it needs no extra libraries. Same functions and JSON shapes as the Linux version.
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Mutex};
use tokio::process::Command;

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

async fn sysctl(name: &str) -> String {
    run("/usr/sbin/sysctl", &["-n", name]).await.unwrap_or_default()
}

// ---------- stats ----------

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

pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0;
    let s = if ok { String::from_utf8_lossy(&buf[..buf.iter().position(|&b| b == 0).unwrap_or(0)]).to_string() } else { String::new() };
    let s = s.trim_end_matches(".local").to_string();
    if s.is_empty() { "mac".into() } else { s }
}

/// Total CPU use in percent, from a short `top` sample (two samples, the second is the real one).
async fn cpu_percent() -> f64 {
    let out = run("/usr/bin/top", &["-l", "2", "-n", "0", "-s", "1"]).await.unwrap_or_default();
    // "CPU usage: 6.25% user, 9.37% sys, 84.37% idle"
    out.lines()
        .filter(|l| l.starts_with("CPU usage"))
        .last()
        .and_then(|l| l.split(',').find(|p| p.contains("idle")))
        .and_then(|p| p.trim().split('%').next().and_then(|n| n.trim().parse::<f64>().ok()))
        .map(|idle| (100.0 - idle).clamp(0.0, 100.0))
        .unwrap_or(0.0)
}

async fn memory() -> (u64, u64) {
    let total: u64 = sysctl("hw.memsize").await.parse().unwrap_or(0);
    let vm = run("/usr/bin/vm_stat", &[]).await.unwrap_or_default();
    let page: u64 = vm.lines().next().and_then(|l| l.split("page size of ").nth(1)).and_then(|s| s.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(16384);
    let get = |k: &str| -> u64 { vm.lines().find(|l| l.starts_with(k)).and_then(|l| l.split(':').nth(1)).and_then(|v| v.trim().trim_end_matches('.').parse().ok()).unwrap_or(0) };
    // "available" the way Activity Monitor sees it: free + inactive + speculative + purgeable
    let avail = (get("Pages free") + get("Pages inactive") + get("Pages speculative") + get("Pages purgeable")) * page;
    (total, avail.min(total))
}

async fn swap() -> (u64, u64) {
    // "total = 2048.00M  used = 380.25M  free = 1667.75M  (encrypted)"
    let s = sysctl("vm.swapusage").await;
    let val = |k: &str| -> u64 {
        s.split(k).nth(1).and_then(|r| r.split_whitespace().nth(1)).and_then(|v| {
            let (n, unit) = v.split_at(v.len().saturating_sub(1));
            let n: f64 = n.parse().ok()?;
            Some((n * match unit { "G" => 1073741824.0, "M" => 1048576.0, "K" => 1024.0, _ => 1.0 }) as u64)
        }).unwrap_or(0)
    };
    (val("total"), val("free"))
}

async fn uptime() -> f64 {
    // "{ sec = 1797533072, usec = 0 } Thu Dec 18 ..."
    let s = sysctl("kern.boottime").await;
    let boot: f64 = s.split("sec = ").nth(1).and_then(|r| r.split(',').next()).and_then(|n| n.trim().parse().ok()).unwrap_or(0.0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if boot > 0.0 { now - boot } else { 0.0 }
}

async fn battery() -> Value {
    // "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=...)	87%; discharging; 4:10 remaining"
    let s = run("/usr/bin/pmset", &["-g", "batt"]).await.unwrap_or_default();
    let Some(line) = s.lines().find(|l| l.contains("InternalBattery")) else { return Value::Null };
    let pct = line.split('\t').nth(1).and_then(|r| r.split('%').next()).and_then(|n| n.trim().parse::<u32>().ok());
    let status = line.split(';').nth(1).map(|x| x.trim().to_string()).unwrap_or_default();
    json!({"percent": pct, "status": status})
}

pub async fn stats() -> R {
    let (cpu, (mem_total, mem_free), (swap_total, swap_free), up, batt) = tokio::join!(cpu_percent(), memory(), swap(), uptime(), battery());
    let mut l = [0f64; 3];
    let n = unsafe { libc::getloadavg(l.as_mut_ptr(), 3) };
    let load: Vec<f64> = l.iter().take(n.max(0) as usize).copied().collect();
    let ver = run("/usr/bin/sw_vers", &["-productVersion"]).await.unwrap_or_default();
    let cores: usize = sysctl("hw.physicalcpu").await.parse().unwrap_or(0);
    let mut disks = vec![];
    // on modern macOS "/" is the read-only system volume; the user's data lives on /System/Volumes/Data
    for p in ["/System/Volumes/Data", "/", &home().to_string_lossy()] {
        if let Some(d) = disk(p) {
            if !disks.iter().any(|x: &Value| x["total"] == d["total"]) {
                disks.push(d);
            }
        }
    }
    Ok(json!({
        "host": hostname(), "os": format!("macOS {ver}").trim().to_string(), "cpu": cpu,
        "cores": if cores > 0 { cores } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) },
        "threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "memTotal": mem_total, "memFree": mem_free, "swapTotal": swap_total, "swapFree": swap_free,
        "uptime": up, "load": load, "temp": Value::Null, "battery": batt, "disks": disks,
    }))
}

// ---------- processes ----------

pub async fn procs() -> R {
    let me = std::env::var("USER").unwrap_or_default();
    let out = run("/bin/ps", &["-A", "-o", "pid=,pcpu=,rss=,user=,comm="]).await?;
    let mut v: Vec<Value> = out
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid: u32 = it.next()?.parse().ok()?;
            let cpu: f64 = it.next()?.parse().ok()?;
            let rss: u64 = it.next()?.parse::<u64>().ok()? * 1024;
            let user = it.next()?.to_string();
            let path = it.collect::<Vec<_>>().join(" ");
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            Some(json!({"pid": pid, "name": name, "cpu": cpu, "rss": rss, "mine": user == me, "user": user}))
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

// ---------- files (same as Linux) ----------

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
    if !std::fs::metadata(&path).map_err(e)?.is_file() {
        return Err("That is not a regular file".into());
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

// ---------- sound (AppleScript volume settings) ----------

async fn osa(script: &str) -> Result<String, String> {
    run("/usr/bin/osascript", &["-e", script]).await
}

pub async fn audio_get() -> R {
    let s = osa("set v to get volume settings\nreturn (output volume of v as text) & \",\" & (output muted of v as text)").await.map_err(|_| "No sound output on this Mac".to_string())?;
    let (v, m) = s.split_once(',').unwrap_or((&s, "false"));
    let vol = v.trim().parse::<u32>().ok();
    if vol.is_none() {
        return Err("No sound output on this Mac (nothing is plugged in)".into());
    }
    Ok(json!({"volume": vol, "muted": m.trim() == "true"}))
}

pub async fn audio_set(p: &Value) -> R {
    if let Some(v) = p["volume"].as_f64() {
        osa(&format!("set volume output volume {}", v.clamp(0.0, 100.0) as u32)).await?;
    }
    if let Some(d) = p["delta"].as_f64() {
        let cur = audio_get().await?["volume"].as_f64().unwrap_or(50.0);
        osa(&format!("set volume output volume {}", (cur + d).clamp(0.0, 100.0) as u32)).await?;
    }
    if let Some(m) = p.get("mute") {
        let target = match m.as_bool() {
            Some(b) => b,
            None => !audio_get().await?["muted"].as_bool().unwrap_or(false),
        };
        osa(&format!("set volume output muted {target}")).await?;
    }
    audio_get().await
}

// ---------- brightness / media: not available on macOS from here ----------

pub async fn brightness_get() -> R {
    Err("Brightness control is not available on Macs from Fleet yet".into())
}

pub async fn brightness_set(_p: &Value) -> R {
    brightness_get().await
}

pub async fn media_get() -> R {
    Ok(json!([]))
}

pub async fn media_cmd(_p: &Value) -> R {
    Err("Media controls are not available on Macs from Fleet yet".into())
}

// ---------- keep awake (caffeinate) ----------

static AWAKE: Mutex<Option<std::process::Child>> = Mutex::new(None);

pub fn awake_get() -> R {
    let mut g = AWAKE.lock().unwrap();
    if let Some(c) = g.as_mut() {
        if !matches!(c.try_wait(), Ok(None)) {
            *g = None;
        }
    }
    Ok(json!({"on": g.is_some()}))
}

pub async fn awake_set(on: bool) -> R {
    let mut g = AWAKE.lock().unwrap();
    if !on {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    } else if g.is_none() {
        // -d display, -i idle, -m disk, -s system (on AC); stays until killed
        let c = std::process::Command::new("/usr/bin/caffeinate").args(["-dims"]).spawn().map_err(|x| format!("Could not keep the Mac awake: {x}"))?;
        *g = Some(c);
    }
    drop(g);
    awake_get()
}

// ---------- power ----------

pub async fn power_can() -> R {
    Ok(json!({"shutdown": "yes", "restart": "yes", "sleep": "yes", "lock": "yes"}))
}

pub async fn power(action: &str) -> R {
    match action {
        // turning the display off locks the Mac when "require password after sleep" is on (the default)
        "lock" => run("/usr/bin/pmset", &["displaysleepnow"]).await.map(|_| ())?,
        "sleep" => run("/usr/bin/pmset", &["sleepnow"]).await.map(|_| ())?,
        "restart" => osa("tell application \"System Events\" to restart").await.map(|_| ()).map_err(|x| format!("Could not restart: {x}"))?,
        "shutdown" => osa("tell application \"System Events\" to shut down").await.map(|_| ()).map_err(|x| format!("Could not shut down: {x}"))?,
        _ => return Err("unknown power action".into()),
    }
    Ok(json!(true))
}
