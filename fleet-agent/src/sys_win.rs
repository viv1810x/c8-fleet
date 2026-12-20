//! Windows side of everything the agent can read or do besides the screen: stats, processes, files,
//! sound, media, brightness, keep-awake and power. Native Windows calls; PowerShell only for the
//! laptop backlight.
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{collections::HashMap, path::{Path, PathBuf}, sync::Mutex, time::Duration};
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::{EqualSid, GetTokenInformation, LookupAccountSidW, TokenUser, PSID, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Threading::*;

type R = Result<Value, String>;

fn e<T: ToString>(x: T) -> String {
    x.to_string()
}

/// A program started from the agent must not flash a console window on the desktop.
pub fn quiet(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\"))
}

/// The app writes paths with forward slashes ("C:/Users/me"); Windows takes those as they are.
/// "/" stands for the list of drives, and "/C:" is how the app names a drive picked from that list.
fn expand(p: &str) -> PathBuf {
    let p = p.trim();
    if p.is_empty() || p == "~" {
        return home();
    }
    if let Some(r) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return home().join(r);
    }
    let mut s = p.replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        s.remove(0);
    }
    if s.len() == 2 && s.ends_with(':') {
        s.push('/');
    }
    PathBuf::from(s)
}

/// A path the way the app shows it: forward slashes, without Windows' internal "\\?\" prefix.
fn show(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = if let Some(r) = s.strip_prefix(r"\\?\UNC\") { format!(r"\\{r}") } else { s.strip_prefix(r"\\?\").unwrap_or(&s).to_string() };
    s.replace('\\', "/")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

fn ft(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

// ---------- stats ----------

pub fn hostname() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "pc".into())
}

/// (all processor time, idle processor time) since Windows started, in 100 ns units
fn cpu_times() -> (u64, u64) {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
        return (0, 0);
    }
    (ft(kernel) + ft(user), ft(idle)) // "kernel" time includes idle time
}

fn reg_text(value: PCWSTR) -> String {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    if r.is_ok() { from_wide(&buf) } else { String::new() }
}

fn os_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let mut name = reg_text(w!("ProductName"));
        // Windows 11 still calls itself "Windows 10" there; the build number tells them apart
        if reg_text(w!("CurrentBuildNumber")).trim().parse::<u32>().unwrap_or(0) >= 22000 {
            name = name.replace("Windows 10", "Windows 11");
        }
        let ver = reg_text(w!("DisplayVersion"));
        let s = format!("{name} {ver}").trim().to_string();
        if s.is_empty() { "Windows".into() } else { s }
    })
    .clone()
}

fn physical_cores() -> usize {
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationProcessorCore};
    let mut len = 0u32;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len);
        if len == 0 {
            return 0;
        }
        let mut buf = vec![0u64; len as usize / 8 + 1]; // u64s, so the records are aligned
        if GetLogicalProcessorInformationEx(RelationProcessorCore, Some(buf.as_mut_ptr() as *mut _), &mut len).is_err() {
            return 0;
        }
        // records of varying length; each starts with its kind (u32) and its size in bytes (u32)
        let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, len as usize);
        let (mut at, mut n) = (0usize, 0usize);
        while at + 8 <= bytes.len() {
            let size = u32::from_ne_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]) as usize;
            if size == 0 {
                break;
            }
            n += 1;
            at += size;
        }
        n
    }
}

fn battery() -> Value {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() || s.BatteryFlag & 128 != 0 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return Value::Null; // no battery
    }
    let status = if s.BatteryFlag & 8 != 0 { "Charging" } else if s.ACLineStatus == 1 { "Plugged in" } else { "Discharging" };
    json!({"percent": s.BatteryLifePercent, "status": status})
}

fn disk(root: &str) -> Option<Value> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let (mut free, mut total) = (0u64, 0u64);
    let path = wide(root);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut free), Some(&mut total), None) }.ok()?;
    (total > 0).then(|| json!({"path": root.trim_end_matches('\\'), "total": total, "free": free}))
}

/// Built-in drives ("C:\", "D:\"...), the Windows drive first.
fn drives() -> Vec<String> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let mask = unsafe { GetLogicalDrives() };
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_uppercase();
    let mut v: Vec<String> = (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|d| {
            let p = wide(d);
            let kind = unsafe { GetDriveTypeW(PCWSTR(p.as_ptr())) };
            kind == 3 || kind == 2 // fixed or removable (a USB stick); not network drives or empty CD drives
        })
        .collect();
    v.sort_by_key(|d| !d.starts_with(&sys));
    v
}

pub async fn stats() -> R {
    use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let a = cpu_times();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let b = cpu_times();
    let (dt, di) = (b.0.saturating_sub(a.0), b.1.saturating_sub(a.1));
    let cpu = if dt == 0 { 0.0 } else { (100.0 * dt.saturating_sub(di) as f64 / dt as f64).clamp(0.0, 100.0) };
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let _ = unsafe { GlobalMemoryStatusEx(&mut m) };
    // Windows reports memory + page file together; the page file alone is the difference
    let swap_total = m.ullTotalPageFile.saturating_sub(m.ullTotalPhys);
    let swap_free = m.ullAvailPageFile.saturating_sub(m.ullAvailPhys).min(swap_total);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let cores = physical_cores();
    let disks: Vec<Value> = drives().iter().filter_map(|d| disk(d)).collect();
    Ok(json!({
        "host": hostname(), "os": os_name(), "cpu": cpu, "cores": if cores > 0 { cores } else { threads }, "threads": threads,
        "memTotal": m.ullTotalPhys, "memFree": m.ullAvailPhys, "swapTotal": swap_total, "swapFree": swap_free,
        "uptime": unsafe { GetTickCount64() } as f64 / 1000.0, "load": Vec::<f64>::new(), "temp": Value::Null, "battery": battery(), "disks": disks,
    }))
}

// ---------- processes ----------

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// The account a process runs as, as raw bytes (a TOKEN_USER record followed by the SID it points at).
fn owner(process: HANDLE) -> Option<Vec<u64>> {
    let mut tok = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut tok) }.ok()?;
    let tok = Handle(tok);
    let mut buf = vec![0u64; 32]; // 256 bytes, aligned; a TOKEN_USER with its SID needs under 100
    let mut len = 0u32;
    unsafe { GetTokenInformation(tok.0, TokenUser, Some(buf.as_mut_ptr() as *mut _), 256, &mut len) }.ok()?;
    Some(buf)
}

fn sid_of(owner: &[u64]) -> PSID {
    unsafe { (*(owner.as_ptr() as *const TOKEN_USER)).User.Sid }
}

fn account_name(owner: &[u64]) -> Option<String> {
    let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
    let (mut nl, mut dl) = (256u32, 256u32);
    let mut kind = SID_NAME_USE::default();
    unsafe { LookupAccountSidW(PCWSTR::null(), sid_of(owner), Some(PWSTR(name.as_mut_ptr())), &mut nl, Some(PWSTR(domain.as_mut_ptr())), &mut dl, &mut kind) }.ok()?;
    Some(from_wide(&name)).filter(|s| !s.is_empty())
}

struct Proc {
    name: String,
    /// processor time used so far, 100 ns units
    time: u64,
    rss: u64,
    owner: Option<Vec<u64>>,
}

fn snapshot(with_owner: bool) -> HashMap<u32, Proc> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut out = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let snap = Handle(snap);
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap.0, &mut pe).is_ok();
        while more {
            let pid = pe.th32ProcessID;
            if pid != 0 {
                let mut p = Proc { name: from_wide(&pe.szExeFile), time: 0, rss: 0, owner: None };
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let h = Handle(h);
                    let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                    if GetProcessTimes(h.0, &mut c, &mut x, &mut k, &mut u).is_ok() {
                        p.time = ft(k) + ft(u);
                    }
                    let mut mc = PROCESS_MEMORY_COUNTERS::default();
                    if K32GetProcessMemoryInfo(h.0, &mut mc, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32).as_bool() {
                        p.rss = mc.WorkingSetSize as u64;
                    }
                    if with_owner {
                        p.owner = owner(h.0);
                    }
                }
                out.insert(pid, p);
            }
            more = Process32NextW(snap.0, &mut pe).is_ok();
        }
    }
    out
}

pub async fn procs() -> R {
    let a = snapshot(false);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let b = snapshot(true);
    let me = owner(unsafe { GetCurrentProcess() });
    let my_name = std::env::var("USERNAME").unwrap_or_default();
    let mut names: HashMap<Vec<u64>, String> = HashMap::new();
    let mut v: Vec<Value> = b
        .iter()
        .map(|(pid, p)| {
            let before = a.get(pid).map(|x| x.time).unwrap_or(p.time);
            let cpu = p.time.saturating_sub(before) as f64 / 1e7 / 0.4 * 100.0;
            let mine = match (&p.owner, &me) {
                (Some(o), Some(m)) => unsafe { EqualSid(sid_of(o), sid_of(m)) }.is_ok(),
                _ => false,
            };
            let user = if mine {
                my_name.clone()
            } else {
                match &p.owner {
                    // a process we may not even look at belongs to Windows itself
                    None => "Windows".to_string(),
                    // the SID itself follows the 16-byte record that points at it
                    Some(o) => names.entry(o[2..].to_vec()).or_insert_with(|| account_name(o).unwrap_or_else(|| "another account".into())).clone(),
                }
            };
            json!({"pid": pid, "name": p.name.strip_suffix(".exe").unwrap_or(&p.name), "cpu": cpu, "rss": p.rss, "user": user, "mine": mine})
        })
        .collect();
    v.sort_by(|x, y| y["cpu"].as_f64().partial_cmp(&x["cpu"].as_f64()).unwrap_or(std::cmp::Ordering::Equal).then(y["rss"].as_u64().cmp(&x["rss"].as_u64())));
    v.truncate(25);
    Ok(Value::Array(v))
}

/// Asks every visible window of process `l` (a pid) to close; counts them in CLOSED.
static CLOSED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
unsafe extern "system" fn close_window(w: HWND, l: LPARAM) -> BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
    let mut pid = 0u32;
    GetWindowThreadProcessId(w, Some(&mut pid));
    if pid == l.0 as u32 && IsWindowVisible(w).as_bool() && PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
        CLOSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    BOOL(1)
}

pub fn kill(p: &Value) -> R {
    let pid = p["pid"].as_u64().ok_or("pid missing")? as u32;
    if pid <= 4 || pid == std::process::id() {
        return Err("Refusing to stop that process".into());
    }
    // "Close it" asks the program nicely, the way clicking its X does. A program with no window
    // cannot be asked, so it is ended; "Force quit" always ends it.
    if !p["force"].as_bool().unwrap_or(false) {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _g = ONE_AT_A_TIME.lock().unwrap();
        CLOSED.store(0, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::EnumWindows(Some(close_window), LPARAM(pid as isize));
        }
        if CLOSED.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            return Ok(json!(true));
        }
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid).map_err(|x| format!("Windows would not let Fleet stop it: {}", x.message()))?;
        let h = Handle(h);
        TerminateProcess(h.0, 1).map_err(|x| format!("Could not stop it: {}", x.message()))?;
    }
    Ok(json!(true))
}

// ---------- files ----------

pub fn fs_list(p: &Value) -> R {
    let asked = p["path"].as_str().unwrap_or("~");
    if asked == "/" || asked == "\\" {
        // above the drives: list them
        let items: Vec<Value> = drives().iter().map(|d| json!({"n": d.trim_end_matches('\\'), "d": true, "s": 0, "m": 0})).collect();
        return Ok(json!({"path": "/", "parent": Value::Null, "items": items}));
    }
    let path = expand(asked);
    let path = std::fs::canonicalize(&path).map_err(|x| format!("{}: {x}", show(&path)))?;
    let mut items = vec![];
    for d in std::fs::read_dir(&path).map_err(e)?.flatten() {
        let md = d.metadata();
        let is_dir = std::fs::metadata(d.path()).map(|m| m.is_dir()).unwrap_or(false);
        items.push(json!({
            "n": d.file_name().to_string_lossy(), "d": is_dir,
            "s": md.as_ref().map(|m| m.len()).unwrap_or(0),
            "m": md.as_ref().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
        }));
    }
    items.sort_by(|a, b| b["d"].as_bool().cmp(&a["d"].as_bool()).then(a["n"].as_str().map(|s| s.to_lowercase()).cmp(&b["n"].as_str().map(|s| s.to_lowercase()))));
    // going up from "C:/" leads to the list of drives
    let parent = path.parent().map(show).unwrap_or_else(|| "/".into());
    Ok(json!({"path": show(&path), "parent": parent, "items": items}))
}

/// A path to read or change must name a real place: a drive ("C:/...") or a network share.
fn real(p: &str) -> Result<PathBuf, String> {
    let path = expand(p);
    if path.is_absolute() { Ok(path) } else { Err("Open a drive first".into()) }
}

pub fn fs_read(p: &Value) -> R {
    use std::io::{Read, Seek, SeekFrom};
    let path = real(p["path"].as_str().ok_or("path missing")?)?;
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
    let path = real(p["path"].as_str().ok_or("path missing")?)?;
    let data = B64.decode(p["data"].as_str().unwrap_or("")).map_err(e)?;
    let off = p["offset"].as_u64().unwrap_or(0);
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(off == 0).open(&path).map_err(e)?;
    f.seek(SeekFrom::Start(off)).map_err(e)?;
    f.write_all(&data).map_err(e)?;
    Ok(json!(true))
}

pub fn fs_op(method: &str, p: &Value) -> R {
    let path = real(p["path"].as_str().ok_or("path missing")?)?;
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
        "fs.rename" => std::fs::rename(&path, real(p["to"].as_str().ok_or("target missing")?)?).map_err(e)?,
        _ => return Err("unknown file action".into()),
    }
    Ok(json!(true))
}

// ---------- sound (the default output device's master volume) ----------

fn speaker() -> Result<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume, String> {
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|_| "No sound output on this PC".to_string())?;
        let dev = all.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|_| "No sound output on this PC (nothing is plugged in)".to_string())?;
        dev.Activate(CLSCTX_ALL, None).map_err(|_| "No sound output on this PC".to_string())
    }
}

fn audio_now() -> R {
    let s = speaker()?;
    unsafe {
        let v = s.GetMasterVolumeLevelScalar().map_err(|x| x.message())?;
        let m = s.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        Ok(json!({"volume": (v * 100.0).round() as u32, "muted": m}))
    }
}

fn audio_change(p: &Value) -> R {
    let s = speaker()?;
    unsafe {
        if let Some(v) = p["volume"].as_f64() {
            s.SetMasterVolumeLevelScalar((v / 100.0).clamp(0.0, 1.0) as f32, std::ptr::null()).map_err(|x| x.message())?;
        }
        if let Some(d) = p["delta"].as_f64() {
            let cur = s.GetMasterVolumeLevelScalar().map_err(|x| x.message())? as f64 * 100.0;
            s.SetMasterVolumeLevelScalar(((cur + d) / 100.0).clamp(0.0, 1.0) as f32, std::ptr::null()).map_err(|x| x.message())?;
        }
        if let Some(m) = p.get("mute") {
            let target = match m.as_bool() {
                Some(b) => b,
                None => !s.GetMute().map(|b| b.as_bool()).unwrap_or(false),
            };
            s.SetMute(target, std::ptr::null()).map_err(|x| x.message())?;
        }
    }
    audio_now()
}

pub async fn audio_get() -> R {
    tokio::task::spawn_blocking(audio_now).await.map_err(e)?
}

pub async fn audio_set(p: &Value) -> R {
    let p = p.clone();
    tokio::task::spawn_blocking(move || audio_change(&p)).await.map_err(e)?
}

// ---------- brightness (laptop screens only; Windows offers it through WMI) ----------

/// Set once Windows has said this PC has no backlight to adjust, so it is not asked again and again.
static NO_BACKLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const NO_BACKLIGHT_MSG: &str = "This machine has no adjustable screen backlight";

fn powershell(script: &str) -> Result<String, String> {
    let o = quiet("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map_err(e)?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

pub async fn brightness_get() -> R {
    if NO_BACKLIGHT.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(NO_BACKLIGHT_MSG.into());
    }
    let r = tokio::task::spawn_blocking(|| powershell("$ErrorActionPreference='Stop'; (Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness | Select-Object -First 1).CurrentBrightness")).await.map_err(e)?;
    match r.ok().and_then(|s| s.parse::<u32>().ok()) {
        Some(v) => Ok(json!({"percent": v.min(100)})),
        None => {
            NO_BACKLIGHT.store(true, std::sync::atomic::Ordering::Relaxed);
            Err(NO_BACKLIGHT_MSG.into())
        }
    }
}

pub async fn brightness_set(p: &Value) -> R {
    let mut target = p["percent"].as_f64();
    if let Some(d) = p["delta"].as_f64() {
        target = Some(brightness_get().await?["percent"].as_f64().unwrap_or(50.0) + d);
    }
    let v = target.ok_or("percent missing")?.clamp(1.0, 100.0) as u32;
    let script = format!(
        "$ErrorActionPreference='Stop'; Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | Select-Object -First 1 | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=[uint32]0; Brightness=[byte]{v}}} | Out-Null"
    );
    tokio::task::spawn_blocking(move || powershell(&script)).await.map_err(e)?.map_err(|_| NO_BACKLIGHT_MSG.to_string())?;
    Ok(json!({"percent": v}))
}

// ---------- media (what Windows shows in its own media controls) ----------

fn media_sessions() -> windows::core::Result<Vec<windows::Media::Control::GlobalSystemMediaTransportControlsSession>> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as Manager;
    let list = Manager::RequestAsync()?.join()?.GetSessions()?;
    Ok((0..list.Size()?).filter_map(|i| list.GetAt(i).ok()).collect())
}

fn media_now() -> Vec<Value> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
    let mut out = vec![];
    for s in media_sessions().unwrap_or_default() {
        let name = s.SourceAppUserModelId().map(|x| x.to_string_lossy()).unwrap_or_default();
        let status = match s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()) {
            Ok(Status::Playing) => "Playing",
            Ok(Status::Paused) => "Paused",
            _ => "Stopped",
        };
        let (title, artist) = match s.TryGetMediaPropertiesAsync().and_then(|a| a.join()) {
            Ok(m) => (m.Title().map(|x| x.to_string_lossy()).unwrap_or_default(), m.Artist().map(|x| x.to_string_lossy()).unwrap_or_default()),
            Err(_) => Default::default(),
        };
        // "Spotify.exe" -> "Spotify"; store apps look like "Publisher.App_id!App" -> "App"
        let app = name.rsplit('!').next().unwrap_or(&name).split('_').next().unwrap_or("").rsplit('.').find(|x| !x.eq_ignore_ascii_case("exe")).unwrap_or("").to_string();
        out.push(json!({"name": name, "app": if app.is_empty() { name.clone() } else { app }, "status": status, "title": title, "artist": artist}));
    }
    out
}

/// Set if Windows' media service ever fails to answer, so the agent stops asking it.
static NO_MEDIA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub async fn media_get() -> R {
    if NO_MEDIA.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(json!([]));
    }
    match tokio::time::timeout(Duration::from_secs(4), tokio::task::spawn_blocking(media_now)).await {
        Ok(r) => Ok(Value::Array(r.map_err(e)?)),
        Err(_) => {
            NO_MEDIA.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(json!([]))
        }
    }
}

pub async fn media_cmd(p: &Value) -> R {
    let (cmd, player) = (p["cmd"].as_str().unwrap_or("").to_string(), p["player"].as_str().map(String::from));
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let all = media_sessions().unwrap_or_default();
        let id = |s: &windows::Media::Control::GlobalSystemMediaTransportControlsSession| s.SourceAppUserModelId().map(|x| x.to_string_lossy()).unwrap_or_default();
        let s = match &player {
            Some(n) => all.iter().find(|s| &id(s) == n),
            None => all.first(),
        }
        .ok_or("Nothing is playing. Open a media player on that machine first.")?;
        let done = match cmd.as_str() {
            "playpause" => s.TryTogglePlayPauseAsync(),
            "next" => s.TrySkipNextAsync(),
            "previous" => s.TrySkipPreviousAsync(),
            "play" => s.TryPlayAsync(),
            "pause" => s.TryPauseAsync(),
            _ => return Err("unknown media command".into()),
        };
        done.and_then(|a| a.join()).map_err(|x| x.message())?;
        Ok(())
    })
    .await
    .map_err(e)??;
    tokio::time::sleep(Duration::from_millis(150)).await; // players take a moment to report the change
    media_get().await
}

// ---------- keep awake ----------

/// Windows ties "stay awake" to the thread that asked, so one thread asks and then waits to be told to stop.
static AWAKE: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);

pub fn awake_get() -> R {
    Ok(json!({"on": AWAKE.lock().unwrap().is_some()}))
}

pub async fn awake_set(on: bool) -> R {
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
    let mut g = AWAKE.lock().unwrap();
    if !on {
        g.take(); // dropping the sender wakes the thread, which lets Windows sleep again
    } else if g.is_none() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            let _ = rx.recv();
            SetThreadExecutionState(ES_CONTINUOUS);
        });
        *g = Some(tx);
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
        "lock" => unsafe { windows::Win32::System::Shutdown::LockWorkStation() }.map_err(|x| format!("Could not lock: {}", x.message()))?,
        "sleep" => {
            // returns only when the PC wakes again, so do not wait for it
            std::thread::spawn(|| unsafe {
                windows::Win32::System::Power::SetSuspendState(0, 0, 0);
            });
        }
        "restart" | "shutdown" => {
            let flag = if action == "restart" { "/r" } else { "/s" };
            let o = quiet("shutdown.exe").args([flag, "/t", "0"]).output().map_err(|x| format!("Could not {action}: {x}"))?;
            if !o.status.success() {
                return Err(format!("Could not {action}: {}", String::from_utf8_lossy(&o.stderr).trim()));
            }
        }
        _ => return Err("unknown power action".into()),
    }
    Ok(json!(true))
}
