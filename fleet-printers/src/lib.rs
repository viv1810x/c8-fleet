//! 3D printers for Fleet.
//!
//! One entry point, [`call`]: a printer's settings, a request name and its parameters go in, JSON comes
//! out. Everything is request and answer (also the camera and the picture of the model), so nothing can
//! queue up on a slow link, and the same requests work inside the app, in Fleet Web and through a Fleet
//! Agent on another machine at home.
//!
//! Printers are reached the way their own software reaches them, on the local network:
//!   moonraker  printers that run Klipper, through Moonraker
//!   octoprint  any printer connected to an OctoPrint server
//!   prusalink  printers that run PrusaLink
//!   sdcp       Elegoo printers that speak SDCP, version 3
//!   bambu      Bambu Lab printers, in their local-network mode
//!   creality   Creality printers with the maker's own software (K1 family, Ender-3 V3 family)
//!
//! Written from the published descriptions of those interfaces; none of their code is used here.
//!
//! Everything here blocks: call it from a thread that may wait (spawn_blocking).
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{atomic::AtomicU64, Mutex, OnceLock},
};

mod bambu;
mod cam;
mod creality;
mod discover;
mod ftps;
pub mod gcode;
mod http;
mod moonraker;
mod mqtt;
mod octoprint;
mod prusalink;
pub mod render;
mod sdcp;
mod threemf;
mod tls;
mod upload;
mod view;

pub type R = Result<Value, String>;

/// One printer, as it is kept in the list of machines.
#[derive(Clone, Debug, Default)]
pub struct Cfg {
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub key: String,
    pub id: String,
    pub cam: String,
}

impl Cfg {
    pub fn from(v: &Value) -> Result<Cfg, String> {
        let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let c = Cfg { kind: s("printer"), host: s("host"), port: v["printerPort"].as_u64().unwrap_or(0).min(65535) as u16, key: s("printerKey"), id: s("printerId"), cam: s("cam") };
        if !c.host.is_empty() && !host_ok(&c.host) {
            return Err("That is not a valid printer address".into());
        }
        Ok(c)
    }
}

/// A host name or an address, nothing that could change where a request goes.
pub(crate) fn host_ok(h: &str) -> bool {
    !h.is_empty() && h.len() < 254 && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
}

/// What every kind of printer can be asked.
pub(crate) trait Driver: Send + Sync {
    fn status(&self) -> R;
    fn files(&self, path: &str) -> R;
    fn start(&self, path: &str) -> Result<(), String>;
    /// pause, resume or cancel
    fn job(&self, what: &str) -> Result<(), String>;
    fn delete(&self, path: &str) -> Result<(), String>;
    /// Sends a file from this machine to the printer's storage; returns its path there.
    fn upload(&self, file: &Path, name: &str, dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String>;
    /// The G-code of a stored file and its size (0 if not known), for drawing the model.
    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String>;
    fn camera(&self) -> Result<cam::Src, String>;
}

pub(crate) fn driver(c: &Cfg) -> Result<Box<dyn Driver>, String> {
    if c.host.is_empty() {
        return Err("The printer has no address".into());
    }
    Ok(match c.kind.as_str() {
        "moonraker" => Box::new(moonraker::Moon::new(c)),
        "octoprint" => Box::new(octoprint::Octo::new(c)),
        "prusalink" => Box::new(prusalink::Prusa::new(c)),
        "sdcp" => Box::new(sdcp::Sdcp::new(c)),
        "bambu" => Box::new(bambu::Bambu::new(c)),
        "creality" => Box::new(creality::Creality::new(c)),
        k => return Err(format!("Fleet does not know printers of the kind \"{k}\"")),
    })
}

static DIR: OnceLock<Mutex<PathBuf>> = OnceLock::new();

/// Where files on their way to a printer are kept (and G-code sent to printers that cannot hand it back).
/// Without this the system's temporary folder is used, which an Android app may not write to.
pub fn set_dir(p: PathBuf) {
    *DIR.get_or_init(|| Mutex::new(PathBuf::new())).lock().unwrap() = p;
}

pub(crate) fn dir() -> PathBuf {
    let d = DIR.get().map(|m| m.lock().unwrap().clone()).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| std::env::temp_dir().join("fleet-printers"));
    let _ = std::fs::create_dir_all(&d);
    d
}

pub(crate) fn rand_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Does this name look like something a filament printer prints from text G-code?
pub(crate) fn is_gcode(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".gcode", ".gco", ".gc", ".g"].iter().any(|e| n.ends_with(e))
}

/// The answer to "how is the printer" when it cannot be reached at all.
pub(crate) fn offline(msg: &str) -> Value {
    json!({"online": false, "state": "offline", "stateText": "Offline", "msg": msg})
}

/// ... and when it is there but wants a key (or another one).
pub(crate) fn locked(msg: &str) -> Value {
    json!({"online": true, "state": "error", "stateText": "Key needed", "needsKey": true, "msg": msg})
}

/// The folder a path is in: `null` at the top.
pub(crate) fn parent_of(p: &str) -> Value {
    match p.rfind('/') {
        _ if p.is_empty() => Value::Null,
        Some(i) => json!(&p[..i]),
        None => json!(""),
    }
}

pub(crate) fn base_name(p: &str) -> &str {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p)
}

type Kept = std::collections::HashMap<String, (std::time::Instant, Value)>;
static CACHE: Mutex<Option<Kept>> = Mutex::new(None);

pub(crate) fn cache_get(key: &str, secs: u64) -> Option<Value> {
    let g = CACHE.lock().unwrap();
    g.as_ref()?.get(key).filter(|(at, _)| at.elapsed().as_secs() < secs).map(|(_, v)| v.clone())
}

pub(crate) fn cache_put(key: &str, v: Value) {
    let mut g = CACHE.lock().unwrap();
    let m = g.get_or_insert_with(Kept::new);
    if m.len() > 400 {
        m.retain(|_, (at, _)| at.elapsed().as_secs() < 600);
    }
    m.insert(key.to_string(), (std::time::Instant::now(), v));
}

/// Things about a printer that rarely change (which heaters it has, where its camera is) are asked
/// for once and remembered for `secs` seconds. Failures are not remembered.
pub(crate) fn cached(key: &str, secs: u64, f: impl FnOnce() -> R) -> R {
    if let Some(v) = cache_get(key, secs) {
        return Ok(v);
    }
    let v = f()?;
    cache_put(key, v.clone());
    Ok(v)
}

fn path_of(p: &Value) -> String {
    p["path"].as_str().unwrap_or("").to_string()
}

/// The one way in. `cfg` is the printer's entry from the list of machines (ignored by the requests
/// that are not about one printer: discover, probe, cams and the staging of an upload).
pub fn call(cfg: &Value, method: &str, p: &Value) -> R {
    match method {
        "discover" => return discover::run(),
        "probe" => return discover::probe(p["host"].as_str().unwrap_or("").trim()),
        "cams" => return Ok(cam::list()),
        "put_begin" | "put_chunk" | "put_state" | "put_abort" => return upload::stage(method, p),
        _ => {}
    }
    let c = Cfg::from(cfg)?;
    // for tests: addresses this program must treat as out of reach, as if they were on another network
    // (a USB camera is not at the printer's address, so it stays reachable)
    let away = std::env::var("FLEET_PRINTER_BLOCK").map(|v| v.split(',').any(|h| h.trim() == c.host)).unwrap_or(false);
    if away && !(method == "snap" && !c.cam.is_empty() && !c.cam.starts_with("http")) {
        let m = format!("Cannot reach the printer at {}. Check that it is on and on the same network.", c.host);
        return if method == "status" { Ok(offline(&m)) } else { Err(m) };
    }
    if method == "snap" {
        return cam::snap(&c);
    }
    match method {
        "status" => {
            // a printer that is being added is trusted as it shows itself now (see tls.rs)
            if p["adding"].as_bool() == Some(true) && c.kind == "bambu" {
                tls::forget(&c.id);
            }
            let mut st = driver(&c)?.status()?;
            st["kind"] = json!(c.kind);
            view::fill_layers(&c, &mut st);
            Ok(st)
        }
        "files" => driver(&c)?.files(&path_of(p)),
        "start" => driver(&c)?.start(&path_of(p)).map(|_| json!({"ok": true})),
        "pause" | "resume" | "cancel" => driver(&c)?.job(method).map(|_| json!({"ok": true})),
        "delete" => driver(&c)?.delete(&path_of(p)).map(|_| json!({"ok": true})),
        "put_end" => upload::finish(&c, p),
        "view" => view::get(&c, p),
        "auth_begin" | "auth_poll" => octoprint::auth(&c, method, p),
        m => Err(format!("unknown printer request {m}")),
    }
}
