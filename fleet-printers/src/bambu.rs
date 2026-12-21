//! Bambu Lab printers, on the home network, the way their maker's own slicer reaches them there. The
//! printer is its own MQTT broker (encrypted, port 8883): it tells how it is and takes requests. Its
//! storage is reached by FTP over TLS (port 990). The cameras of the A1 and P1 families send pictures
//! on port 6000. The password for all three is the access code shown on the printer's screen.
//!
//! Watching works on every printer. Whether an app other than the maker's own may start, pause and
//! stop prints is the printer's decision: newer firmware allows it only in "LAN Only Mode" with
//! "Developer Mode" turned on. The printer says which it is, and Fleet passes that on.
//!
//! These printers print sliced 3MF files (a zip with the G-code inside), not bare G-code.
use crate::{base_name, cache_get, cache_put, cam, dir, ftps::Ftp, locked, mqtt::{Mqtt, Packet}, offline, parent_of, rand_hex, threemf, tls::Tls, Cfg, Driver, R};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    net::UdpSocket,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

const USER: &str = "bblp";
const LOST: &str = "The connection to the printer was lost.";
const NEED_CODE: &str = "This printer asks for its access code. It is shown on the printer's screen: Settings, then the network (or LAN Only Mode) page.";
const BAD_CODE: &str = "The printer did not accept the access code. It is shown on the printer's screen: Settings, then the network (or LAN Only Mode) page.";
const WATCH_ONLY: &str = "This printer lets other apps watch, but not control it. To start, pause and stop prints from Fleet, turn on LAN Only Mode and then Developer Mode on the printer's screen (in its settings).";
const ONLY_3MF: &str = "Bambu Lab printers print sliced 3MF files. In the slicer, slice the plate and export it as a sliced file (.gcode.3mf), then send that.";
const NOT_SLICED: &str = "That 3MF file has no sliced plate in it. In the slicer, slice the plate and export it as a sliced file (.gcode.3mf), then send that.";

// ---------------------------------------------------------------- the connection that tells how the printer is

#[derive(Default)]
struct Shared {
    up: bool,
    gone: bool,
    denied: bool,
    error: String,
    /// everything the printer has said about itself, newer over older
    print: Value,
    modules: Value,
    serial: String,
    answers: HashMap<String, Value>,
}

struct Session {
    sh: Mutex<Shared>,
    cv: Condvar,
    tx: Mutex<mpsc::Sender<Value>>,
    used: Mutex<Instant>,
}

static SESSIONS: Mutex<Option<HashMap<String, Arc<Session>>>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

/// Newer values over older ones; lists are replaced whole.
fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

fn seq_of(v: &Value) -> String {
    match &v["sequence_id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn handle(s: &Session, topic: &str, payload: &[u8]) {
    let Some(serial) = topic.strip_prefix("device/").and_then(|t| t.strip_suffix("/report")) else { return };
    let Ok(v) = serde_json::from_slice::<Value>(payload) else { return };
    let mut g = s.sh.lock().unwrap();
    if g.serial.is_empty() {
        g.serial = serial.to_string();
    } else if g.serial != serial {
        return;
    }
    if let Some(p) = v.get("print").filter(|p| p.is_object()) {
        if p["command"] == "push_status" {
            merge(&mut g.print, p);
        } else {
            if g.answers.len() > 64 {
                g.answers.clear();
            }
            g.answers.insert(seq_of(p), p.clone());
        }
    }
    if v["info"]["command"] == "get_version" && v["info"]["module"].is_array() {
        g.modules = v["info"]["module"].clone();
    }
    s.cv.notify_all();
}

fn run(c: Cfg, port: u16, s: Arc<Session>, rx: mpsc::Receiver<Value>) {
    let end = |why: &str, denied: bool| {
        let mut g = s.sh.lock().unwrap();
        g.up = false;
        g.gone = true;
        g.denied = denied;
        if g.error.is_empty() {
            g.error = why.to_string();
        }
        s.cv.notify_all();
    };
    let tls = match Tls::new(&c.host, &c.id, true) {
        Ok(t) => t,
        Err(e) => return end(&e, false),
    };
    let stream = match tls.open(port, 8) {
        Ok(x) => x,
        Err(f) => return end(&f.msg, false),
    };
    // which printer this is: saved when it was added, else what its certificate says, else its first message
    let mut serial = if c.id.is_empty() { tls.seen().map(|x| x.cn).unwrap_or_default() } else { c.id.clone() };
    s.sh.lock().unwrap().serial = serial.clone();
    let mut m = Mqtt::new(stream);
    if m.connect(&format!("fleet-{}", rand_hex(6)), USER, &c.key, 60).is_err() {
        return end(LOST, false);
    }
    loop {
        match m.read() {
            Ok(Some(Packet::ConnAck(0))) => break,
            Ok(Some(Packet::ConnAck(_))) => return end(BAD_CODE, true),
            // (hanging up instead of answering is how some say no)
            Err(_) => return end("The printer closed the connection. The access code may be wrong (it is shown on the printer's screen, in its network settings), or too many apps are connected to the printer.", true),
            Ok(Some(_)) => {}
            Ok(None) => return end("The printer did not answer. Try again in a moment.", false),
        }
    }
    // short waits from here on, so that requests waiting to go out are not held up by reading
    let _ = m.s.sock.set_read_timeout(Some(Duration::from_millis(150)));
    let mut topics: Vec<String> = if serial.is_empty() { vec!["#".into(), "device/+/report".into()] } else { vec![format!("device/{serial}/report")] };
    if m.subscribe(&topics.pop().unwrap()).is_err() {
        return end(LOST, false);
    }
    let (mut listening, mut asked, mut pinged) = (false, false, Instant::now());
    loop {
        if listening && !serial.is_empty() {
            let to = format!("device/{serial}/request");
            if !asked {
                // once per connection: the slower printers only tell what changed, unless asked for all of it
                asked = true;
                let version = json!({"info": {"sequence_id": "0", "command": "get_version"}}).to_string();
                let all = json!({"pushing": {"sequence_id": "0", "command": "pushall", "version": 1, "push_target": 1}}).to_string();
                if m.publish(&to, version.as_bytes(), false).is_err() || m.publish(&to, all.as_bytes(), false).is_err() {
                    return end(LOST, false);
                }
            }
            while let Ok(msg) = rx.try_recv() {
                if m.publish(&to, msg.to_string().as_bytes(), true).is_err() {
                    return end(LOST, false);
                }
            }
        }
        if pinged.elapsed() > Duration::from_secs(25) {
            pinged = Instant::now();
            if m.ping().is_err() {
                return end(LOST, false);
            }
        }
        match m.read() {
            Ok(Some(Packet::SubAck(0x80))) => match topics.pop() {
                Some(t) if m.subscribe(&t).is_ok() => {}
                _ => return end("The printer would not tell Fleet how it is. Remove it from Fleet and add it again.", false),
            },
            Ok(Some(Packet::SubAck(_))) => {
                listening = true;
                s.sh.lock().unwrap().up = true;
                s.cv.notify_all();
            }
            Ok(Some(Packet::Publish { topic, payload })) => {
                handle(&s, &topic, &payload);
                if serial.is_empty() {
                    serial = s.sh.lock().unwrap().serial.clone();
                }
            }
            Ok(_) => {}
            Err(_) => return end(LOST, false),
        }
        // kept for a while after the last question: connecting anew makes the printer send everything again
        if s.used.lock().unwrap().elapsed() > Duration::from_secs(300) {
            m.bye();
            return end(LOST, false);
        }
    }
}

/// The connection to this printer, made if there is none. `Err((true, ..))`: the access code was not accepted.
fn session(c: &Cfg, port: u16) -> Result<Arc<Session>, (bool, String)> {
    let s = {
        let mut g = SESSIONS.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        let key = format!("{}|{port}|{}", c.host, c.key);
        match m.get(&key).filter(|s| !s.sh.lock().unwrap().gone) {
            Some(s) => s.clone(),
            None => {
                m.retain(|_, s| !s.sh.lock().unwrap().gone);
                let (tx, rx) = mpsc::channel();
                let s = Arc::new(Session { sh: Mutex::new(Shared::default()), cv: Condvar::new(), tx: Mutex::new(tx), used: Mutex::new(Instant::now()) });
                m.insert(key, s.clone());
                let (c2, s2) = (c.clone(), s.clone());
                std::thread::spawn(move || run(c2, port, s2, rx));
                s
            }
        }
    };
    *s.used.lock().unwrap() = Instant::now();
    let err = {
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(14), |sh| !sh.up && !sh.gone).unwrap();
        if g.up && !g.gone {
            None
        } else {
            Some((g.denied, if g.error.is_empty() { format!("Cannot reach the printer at {}.", c.host) } else { g.error.clone() }))
        }
    };
    match err {
        None => Ok(s),
        Some(e) => Err(e),
    }
}

// ---------------------------------------------------------------- what the printer says, in Fleet's words

fn stage_name(code: i64) -> &'static str {
    match code {
        1 => "Levelling the bed",
        2 => "Heating the bed",
        3 => "Measuring vibration",
        4 => "Changing filament",
        7 => "Heating up",
        8 | 19 => "Calibrating the flow",
        9 => "Scanning the bed",
        10 => "Checking the first layer",
        13 => "Homing",
        14 => "Cleaning the nozzle",
        22 => "Unloading filament",
        24 => "Loading filament",
        29 => "Cooling the chamber",
        49 => "Heating the chamber",
        _ => "Printing",
    }
}

/// Newer printers say "watch only" with one bit of a number; older ones do not have the notion.
fn watch_only(print: &Value) -> bool {
    match print["fun"].as_str().map(|f| f.trim().trim_start_matches("0x").trim_start_matches("0X")).filter(|f| !f.is_empty()).and_then(|f| u64::from_str_radix(f, 16).ok()) {
        Some(fun) => fun & 0x2000_0000 != 0,
        None => print["flag3"].as_u64().map_or(false, |f| f & 0x10 != 0),
    }
}

/// The plate being printed, from "…/plate_3.gcode" or the printer's own count.
fn plate_of(print: &Value) -> u32 {
    let g = print["gcode_file"].as_str().unwrap_or("").to_ascii_lowercase();
    g.rsplit_once("plate_").and_then(|(_, r)| r.strip_suffix(".gcode")).and_then(|n| n.parse().ok()).or(print["plate_idx"].as_u64().map(|n| n as u32)).unwrap_or(0)
}

fn model_name(modules: &Value) -> String {
    let all = modules.as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    if let Some(n) = all.iter().find_map(|m| m["product_name"].as_str().filter(|n| !n.is_empty())) {
        return n.trim_start_matches("Bambu Lab ").to_string();
    }
    // older firmware names the board and the project instead
    let Some(ap) = all.iter().find(|m| m["hw_ver"].as_str().map_or(false, |h| h.starts_with("AP0"))) else { return String::new() };
    code_name(ap["project_name"].as_str().unwrap_or("")).unwrap_or(match ap["hw_ver"].as_str() {
        Some("AP02") => "X1E",
        Some("AP05") if ap["project_name"].as_str().unwrap_or("").is_empty() => "X1 Carbon",
        _ => "",
    }).to_string()
}

/// The names of the model codes these printers announce themselves with.
fn code_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "BL-P001" | "3DPrinter-X1-Carbon" => "X1 Carbon",
        "BL-P002" | "3DPrinter-X1" => "X1",
        "C13" => "X1E",
        "C11" => "P1P",
        "C12" => "P1S",
        "N1" => "A1 mini",
        "N2S" => "A1",
        "N7" => "P2S",
        "O1D" => "H2D",
        _ => return None,
    })
}

fn unify(print: &Value, modules: &Value) -> Value {
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0.0);
    let gs = print["gcode_state"].as_str().unwrap_or("").to_ascii_uppercase();
    let stage = print["stg_cur"].as_i64().unwrap_or(-1);
    let err = print["print_error"].as_i64().unwrap_or(0);
    let (state, text) = match gs.as_str() {
        "RUNNING" => ("printing", stage_name(stage)),
        "PREPARE" | "SLICING" | "INIT" => ("printing", "Getting ready"),
        "PAUSE" if stage == 6 => ("paused", "Out of filament"),
        "PAUSE" => ("paused", "Paused"),
        "FINISH" => ("finished", "Finished"),
        // (stopping a print is a "failure" with one particular number)
        "FAILED" if err == 0 || err == 0x0300_400C => ("cancelled", "Stopped"),
        "FAILED" => ("error", "Failed"),
        _ => ("idle", "Ready"),
    };
    let active = matches!(state, "printing" | "paused");
    // temperatures: newer firmware packs the target and the reading into one number
    let packed = |v: &Value| v.as_i64().map(|t| ((t & 0xFFFF) as f64, ((t >> 16) & 0xFFFF) as f64));
    let mut temps = Vec::new();
    let nozzles: Vec<(i64, f64, f64)> = print["device"]["extruder"]["info"].as_array().into_iter().flatten().filter_map(|e| packed(&e["temp"]).map(|(a, t)| (e["id"].as_i64().unwrap_or(0), a, t))).collect();
    if nozzles.is_empty() {
        if print["nozzle_temper"].is_number() {
            temps.push(json!({"name": "Nozzle", "actual": num(&print["nozzle_temper"]), "target": num(&print["nozzle_target_temper"])}));
        }
    } else {
        for (id, a, t) in &nozzles {
            let name = match (nozzles.len(), id) {
                (1, _) => "Nozzle",
                (_, 0) => "Right nozzle",
                _ => "Left nozzle",
            };
            temps.push(json!({"name": name, "actual": a, "target": t}));
        }
    }
    match packed(&print["device"]["bed"]["info"]["temp"]) {
        Some((a, t)) => temps.push(json!({"name": "Bed", "actual": a, "target": t})),
        None if print["bed_temper"].is_number() => temps.push(json!({"name": "Bed", "actual": num(&print["bed_temper"]), "target": num(&print["bed_target_temper"])})),
        None => {}
    }
    // (printers without a chamber sensor report a small fixed number)
    match packed(&print["device"]["ctc"]["info"]["temp"]) {
        Some((a, t)) if a > 5.5 => temps.push(json!({"name": "Chamber", "actual": a, "target": t})),
        None if num(&print["chamber_temper"]) > 5.5 => temps.push(json!({"name": "Chamber", "actual": num(&print["chamber_temper"]), "target": 0})),
        _ => {}
    }
    let (task, gfile) = (print["subtask_name"].as_str().unwrap_or("").trim(), print["gcode_file"].as_str().unwrap_or("").trim());
    let shown = if !task.is_empty() { task.to_string() } else if gfile.to_ascii_lowercase().contains("metadata/plate_") { String::new() } else { base_name(gfile).to_string() };
    let has_job = state != "idle" && !(task.is_empty() && gfile.is_empty());
    let began = num(&print["gcode_start_time"]) as u64;
    let locked = watch_only(print);
    let model = model_name(modules);
    let msg = if err != 0 && (state == "error" || active) {
        format!("The printer reports a problem ({:04X}_{:04X}). Look at its screen.", (err >> 16) & 0xFFFF, err & 0xFFFF)
    } else {
        String::new()
    };
    json!({
        "online": true, "state": state, "stateText": text, "msg": msg,
        "note": if locked { WATCH_ONLY } else { "" },
        "file": if has_job { shown } else { String::new() },
        // not a path on the printer: where the file of the job is has to be looked for (see `find_job`)
        "path": if has_job { format!("job|{}|{gfile}|{task}", plate_of(print)) } else { String::new() },
        "progress": if state == "finished" { 1.0 } else { (num(&print["mc_percent"]) / 100.0).clamp(0.0, 1.0) },
        "elapsed": if active && began > 0 { crate::now_secs().saturating_sub(began) } else { 0 },
        "left": if active { (num(&print["mc_remaining_time"]) * 60.0) as u64 } else { 0 },
        "layer": num(&print["layer_num"]) as u64, "layers": num(&print["total_layer_num"]) as u64, "filePos": 0, "fileSize": 0,
        "temps": temps, "name": if model.is_empty() { "Bambu Lab printer".to_string() } else { format!("Bambu Lab {model}") }, "model": model,
        "caps": {"files": true, "upload": true, "control": !locked, "view": true, "delete": true, "camera": true, "folders": true, "layerOnly": false},
    })
}

/// The names the file of a job may have on the printer's storage: the printer names the job, not the file.
fn job_names(task: &str, gfile: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |n: String| {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    };
    let is_3mf = |n: &str| n.to_ascii_lowercase().ends_with(".3mf");
    if is_3mf(gfile) {
        add(base_name(gfile).to_string());
    }
    // characters a file name cannot have are stored as their number
    let stored: String = task.chars().map(|c| if "/\\:*?\"<>|".contains(c) { format!("{:02x}", c as u32) } else { c.to_string() }).collect();
    for name in [task.to_string(), stored] {
        if name.is_empty() || name.contains(['/', '\\']) {
            continue;
        }
        if is_3mf(&name) {
            add(name);
        } else {
            add(format!("{name}.gcode.3mf"));
            add(format!("{name}.3mf"));
        }
    }
    let g = base_name(gfile);
    if !g.is_empty() && !is_3mf(g) && g != task && !gfile.to_ascii_lowercase().contains("metadata/plate_") {
        add(format!("{g}.gcode.3mf"));
        add(format!("{g}.3mf"));
    }
    out
}

// ---------------------------------------------------------------- the camera of the A1 and P1 families

struct Feed {
    last: Mutex<Option<(Instant, Vec<u8>)>>,
    cv: Condvar,
    used: Mutex<Instant>,
    ended: Mutex<Option<String>>,
}

static FEEDS: Mutex<Option<HashMap<String, Arc<Feed>>>> = Mutex::new(None);

fn feed_loop(tls: Tls, port: u16, code: String, feed: Arc<Feed>) {
    let end = |why: &str| {
        *feed.ended.lock().unwrap() = Some(why.to_string());
        feed.cv.notify_all();
    };
    let mut s = match tls.open(port, 8) {
        Ok(s) => s,
        Err(f) if f.away => return end(""),
        Err(f) => return end(&f.msg),
    };
    // who is asking: a fixed-size record, the name and the access code each in 32 bytes
    let mut hello = Vec::with_capacity(80);
    for n in [0x40u32, 0x3000, 0, 0] {
        hello.extend_from_slice(&n.to_le_bytes());
    }
    for t in [USER, code.as_str()] {
        let mut b = [0u8; 32];
        let n = t.len().min(32);
        b[..n].copy_from_slice(&t.as_bytes()[..n]);
        hello.extend_from_slice(&b);
    }
    if s.write_all(&hello).and_then(|_| s.flush()).is_err() {
        return end("The camera hung up.");
    }
    loop {
        // each picture: 16 bytes that start with its length, then a JPEG
        let mut head = [0u8; 16];
        if s.read_exact(&mut head).is_err() {
            return end("The camera stopped sending. The access code may be wrong, or the camera is turned off on the printer.");
        }
        let n = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if n == 0 || n > 8 << 20 {
            return end("The camera sent something that is not a picture.");
        }
        let mut pic = vec![0u8; n];
        if s.read_exact(&mut pic).is_err() {
            return end("The camera stopped sending.");
        }
        if pic.starts_with(&[0xFF, 0xD8]) {
            *feed.last.lock().unwrap() = Some((Instant::now(), pic));
            feed.cv.notify_all();
        }
        if feed.used.lock().unwrap().elapsed() > Duration::from_secs(12) {
            return end("");
        }
    }
}

// ---------------------------------------------------------------- the driver

pub struct Bambu {
    c: Cfg,
    port: u16,
}

/// A file kept on this device only while it is being read; gone when this is.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Unpacked {
    r: Box<dyn Read + Send>,
    _file: Scratch,
}

impl Read for Unpacked {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.r.read(b)
    }
}

fn is_3mf(p: &str) -> bool {
    p.to_ascii_lowercase().ends_with(".3mf")
}

/// How a file on the printer's storage is named when it is told to print it. The first three families
/// (X1, P1, A1) name their memory card; the ones after them take the address the file was sent to.
fn print_address(model: &str, path: &str) -> String {
    let m = model.to_ascii_lowercase();
    let card = m.starts_with("x1") || m == "p1p" || m == "p1s" || m == "a1" || m.starts_with("a1 ") || m == "a1m";
    let path = path.trim_start_matches('/');
    if card { format!("file:///sdcard/{path}") } else { format!("ftp:///{path}") }
}

impl Bambu {
    pub fn new(c: &Cfg) -> Bambu {
        Bambu { c: c.clone(), port: if c.port == 0 { 8883 } else { c.port } }
    }

    /// The printer's storage and camera are on their well-known ports. (Not so the pretend printer of the
    /// tests, which cannot use those: its three ports sit side by side.)
    fn side_port(&self, usual: u16, nth: u16) -> u16 {
        if self.port == 8883 {
            usual
        } else {
            self.port.saturating_add(nth)
        }
    }

    fn session(&self) -> Result<Arc<Session>, String> {
        if self.c.key.is_empty() {
            return Err(NEED_CODE.into());
        }
        session(&self.c, self.port).map_err(|e| e.1)
    }

    /// The printer's number: saved when it was added, or learned since.
    fn serial(&self) -> String {
        if !self.c.id.is_empty() {
            return self.c.id.clone();
        }
        cache_get(&format!("bambu|{}|serial", self.c.host), 86_400).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }

    fn storage(&self) -> Result<Ftp, String> {
        if self.c.key.is_empty() {
            return Err(NEED_CODE.into());
        }
        let tls = Tls::new(&self.c.host, &self.serial(), true)?;
        Ftp::open(&tls, self.side_port(990, 1), USER, &self.c.key).map_err(|(denied, e)| if denied { BAD_CODE.to_string() } else { e })
    }

    /// Sends a request and waits for the printer to say how it went.
    fn ask(&self, s: &Session, mut msg: Value, secs: u64) -> Result<(), String> {
        let id = format!("{}", 20_000 + SEQ.fetch_add(1, Ordering::Relaxed) + (crate::now_secs() % 100_000) * 10);
        msg["print"]["sequence_id"] = json!(id);
        let what = msg["print"]["command"].as_str().unwrap_or("").to_string();
        s.tx.lock().unwrap().send(msg).map_err(|_| LOST.to_string())?;
        let g = s.sh.lock().unwrap();
        let (mut g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(secs), |sh| !sh.answers.contains_key(&id) && !sh.gone).unwrap();
        match g.answers.remove(&id) {
            Some(a) => {
                let res = a["result"].as_str().unwrap_or("success").to_ascii_lowercase();
                if res.is_empty() || res == "success" {
                    return Ok(());
                }
                let reason = a["reason"].as_str().unwrap_or("").trim().to_string();
                Err(if reason.to_ascii_lowercase().contains("verify") || a["err_code"].as_i64() == Some(84_033_543) {
                    WATCH_ONLY.to_string()
                } else if reason.is_empty() || reason.eq_ignore_ascii_case("fail") {
                    "The printer refused that. Look at its screen for the reason.".to_string()
                } else {
                    format!("The printer refused that: {reason}")
                })
            }
            None if g.gone => Err(if g.error.is_empty() { LOST.into() } else { g.error.clone() }),
            None => {
                // no word from the printer: did it do it anyway?
                let now = g.print["gcode_state"].as_str().unwrap_or("").to_ascii_uppercase();
                let did = match what.as_str() {
                    "pause" => now == "PAUSE",
                    "resume" => now == "RUNNING",
                    "stop" => !matches!(now.as_str(), "RUNNING" | "PAUSE" | "PREPARE"),
                    _ => matches!(now.as_str(), "RUNNING" | "PREPARE" | "SLICING"),
                };
                if did {
                    Ok(())
                } else {
                    Err("The printer did not answer. Look at the printer to see whether it did it.".into())
                }
            }
        }
    }

    /// What the printer last said about itself (asked for if nothing has been heard yet).
    fn heard(&self, s: &Session) -> Value {
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(8), |sh| sh.print.get("gcode_state").is_none() && !sh.gone).unwrap();
        if !g.serial.is_empty() && self.c.id.is_empty() {
            cache_put(&format!("bambu|{}|serial", self.c.host), json!(g.serial));
        }
        g.print.clone()
    }

    fn may_control(&self, print: &Value) -> Result<(), String> {
        if watch_only(print) {
            return Err(WATCH_ONLY.into());
        }
        Ok(())
    }

    fn plate_key(&self, path: &str) -> String {
        format!("bambu|{}|plate|{path}", self.c.host)
    }

    /// Where the file of the running job is on the printer's storage, and which plate of it is printed.
    fn find_job(&self, job: &str) -> Result<(String, u32), String> {
        let key = format!("bambu|{}|job|{job}", self.c.host);
        if let Some(v) = cache_get(&key, 900) {
            return Ok((v["p"].as_str().unwrap_or("").to_string(), v["n"].as_u64().unwrap_or(0) as u32));
        }
        let mut parts = job.splitn(3, '|');
        let plate: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let (gfile, task) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let names = job_names(task, gfile);
        let mut f = self.storage()?;
        // prints sent from the slicer or the cloud are kept in "cache", files put there by hand at the top
        let mut best: Option<(usize, u64, String)> = None;
        for folder in ["/cache", "/"] {
            for e in f.list(folder).unwrap_or_default() {
                let Some(rank) = names.iter().position(|n| *n == e.name) else { continue };
                if e.dir {
                    continue;
                }
                // the likeliest name first; among files of the same name, the newest
                if best.as_ref().map_or(true, |(r, t, _)| rank < *r || (rank == *r && e.time > *t)) {
                    best = Some((rank, e.time, format!("{}/{}", folder.trim_end_matches('/'), e.name)));
                }
            }
        }
        f.bye();
        let (_, _, path) = best.ok_or("Fleet could not find this print's file on the printer's storage, so there is no model to draw. (Prints started from the maker's cloud are not always kept there.)")?;
        cache_put(&key, json!({"p": path, "n": plate}));
        Ok((path, plate))
    }

    /// Which plate of a stored 3MF file is sliced, from the end of the file (where a zip lists its contents).
    /// Which plate of a file on the printer is sliced: `None` when the file could not be looked into,
    /// `Some(None)` when it holds no sliced plate at all.
    fn peek_plate(&self, f: &mut Ftp, path: &str) -> Option<Option<u32>> {
        let (tail, len) = f.tail(path, threemf::TAIL).ok()?;
        let all = threemf::entries_in(&tail, len).ok()?;
        Some(threemf::plate(&all, 0).map(|p| p.0))
    }

    /// Which model this is; it says so shortly after the connection is made.
    fn model(&self, s: &Session) -> String {
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(3), |sh| sh.modules.as_array().map_or(true, |a| a.is_empty()) && !sh.gone).unwrap();
        model_name(&g.modules)
    }
}

impl Driver for Bambu {
    fn status(&self) -> R {
        let need = |msg: &str| {
            let mut v = locked(msg);
            v["stateText"] = json!("Access code needed");
            v
        };
        if self.c.key.is_empty() {
            return Ok(need(NEED_CODE));
        }
        let s = match session(&self.c, self.port) {
            Ok(s) => s,
            Err((true, e)) => return Ok(need(&e)),
            Err((false, e)) => return Ok(offline(&e)),
        };
        let print = self.heard(&s);
        if print.get("gcode_state").is_none() {
            let g = s.sh.lock().unwrap();
            return if g.gone { Ok(offline(if g.error.is_empty() { LOST } else { &g.error })) } else { Err("The printer is there but did not say how it is. Try again in a moment.".into()) };
        }
        let modules = s.sh.lock().unwrap().modules.clone();
        Ok(unify(&print, &modules))
    }

    fn files(&self, path: &str) -> R {
        let t = path.trim_matches('/');
        let p = format!("/{t}");
        let mut f = self.storage()?;
        let list = f.list(&p);
        f.bye();
        let (mut dirs, mut files): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
        for e in list? {
            let full = format!("{}/{}", p.trim_end_matches('/'), e.name);
            let v = json!({"n": e.name, "d": e.dir, "s": e.size, "t": e.time, "p": full, "k": !e.dir && is_3mf(&e.name)});
            if e.dir {
                dirs.push(v);
            } else {
                files.push(v);
            }
        }
        dirs.sort_by_key(|d| d["n"].as_str().unwrap_or("").to_lowercase());
        files.sort_by_key(|f| (std::cmp::Reverse(f["t"].as_u64().unwrap_or(0)), f["n"].as_str().unwrap_or("").to_lowercase()));
        dirs.extend(files);
        Ok(json!({"path": p, "parent": if t.is_empty() { Value::Null } else { parent_of(&p) }, "items": dirs, "readOnly": false}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        if !is_3mf(path) {
            return Err(ONLY_3MF.into());
        }
        let s = self.session()?;
        let print = self.heard(&s);
        self.may_control(&print)?;
        if matches!(print["gcode_state"].as_str().unwrap_or("").to_ascii_uppercase().as_str(), "RUNNING" | "PAUSE" | "PREPARE" | "SLICING") {
            return Err("The printer is busy with another print.".into());
        }
        // is the file there, and which of its plates is sliced
        let mut f = self.storage()?;
        let name = base_name(path).to_string();
        let folder = parent_of(path).as_str().filter(|d| !d.is_empty()).unwrap_or("/").to_string();
        let there = f.list(&folder)?.iter().any(|e| !e.dir && e.name == name);
        let plate = if !there {
            0
        } else {
            match cache_get(&self.plate_key(path), 7 * 86_400).and_then(|v| v.as_u64()) {
                Some(n) => n as u32,
                None => match self.peek_plate(&mut f, path) {
                    Some(Some(n)) => n,
                    Some(None) => {
                        f.bye();
                        return Err(NOT_SLICED.into());
                    }
                    None => 1,
                },
            }
        };
        f.bye();
        if !there {
            return Err("The printer cannot find that file.".into());
        }
        let ams = print["ams"]["ams"].as_array().map_or(false, |a| !a.is_empty());
        let msg = json!({"print": {
            "command": "project_file", "param": format!("Metadata/plate_{plate}.gcode"), "url": print_address(&self.model(&s), path), "file": "", "md5": "",
            "subtask_name": name, "project_id": "0", "profile_id": "0", "task_id": "0", "subtask_id": "0",
            // level the bed first; none of the optional measuring; filament from the first slot of the filament changer if there is one
            // (the same two choices once more as numbers: newer printers go by those)
            "bed_type": "auto", "bed_leveling": true, "bed_levelling": true, "auto_bed_leveling": 1, "flow_cali": false, "extrude_cali_flag": 0,
            "vibration_cali": false, "layer_inspect": false, "timelapse": false,
            "use_ams": ams, "ams_mapping": [0],
        }});
        self.ask(&s, msg, 10)
    }

    fn job(&self, what: &str) -> Result<(), String> {
        let s = self.session()?;
        let print = self.heard(&s);
        self.may_control(&print)?;
        let now = print["gcode_state"].as_str().unwrap_or("").to_ascii_uppercase();
        let cmd = match (what, now.as_str()) {
            ("pause", "RUNNING" | "PREPARE" | "SLICING") => "pause",
            ("resume", "PAUSE") => "resume",
            ("cancel", "RUNNING" | "PREPARE" | "SLICING" | "PAUSE") => "stop",
            ("resume", _) => return Err("The print is not paused.".into()),
            _ => return Err("Nothing is being printed.".into()),
        };
        self.ask(&s, json!({"print": {"command": cmd, "param": ""}}), 8)
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        // the file being printed stays
        if let Ok(s) = self.session() {
            let print = self.heard(&s);
            if matches!(print["gcode_state"].as_str().unwrap_or("").to_ascii_uppercase().as_str(), "RUNNING" | "PAUSE" | "PREPARE" | "SLICING") {
                let names = job_names(print["subtask_name"].as_str().unwrap_or(""), print["gcode_file"].as_str().unwrap_or(""));
                if names.iter().any(|n| n == base_name(path)) {
                    return Err("That file is being printed. Stop the print first.".into());
                }
            }
        }
        let mut f = self.storage()?;
        let r = match path.strip_suffix('/') {
            Some(folder) => f.delete_dir(folder, 0),
            None => f.delete(path),
        };
        f.bye();
        r
    }

    fn upload(&self, file: &Path, name: &str, dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        let on_printer = format!("{}/{name}", format!("/{}", dir.trim_matches('/')).trim_end_matches('/'));
        if print {
            // said before the file travels, not after
            if !is_3mf(name) {
                return Err(ONLY_3MF.into());
            }
            if matches!(File::open(file).ok().and_then(|mut z| threemf::entries(&mut z).ok()), Some(all) if threemf::plate(&all, 0).is_none()) {
                return Err(NOT_SLICED.into());
            }
            let s = self.session()?;
            self.may_control(&self.heard(&s))?;
        }
        let mut src = File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let mut f = self.storage()?;
        let r = f.store(&on_printer, &mut src, sent);
        f.bye();
        r?;
        if is_3mf(name) {
            if let Some((n, _)) = File::open(file).ok().and_then(|mut z| threemf::entries(&mut z).ok()).as_ref().and_then(|all| threemf::plate(all, 0)) {
                cache_put(&self.plate_key(&on_printer), json!(n));
            }
        }
        if print {
            self.start(&on_printer)?;
        }
        Ok(on_printer)
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let (real, plate) = match path.strip_prefix("job|") {
            Some(job) => self.find_job(job)?,
            None => (path.to_string(), cache_get(&self.plate_key(path), 7 * 86_400).and_then(|v| v.as_u64()).unwrap_or(0) as u32),
        };
        let kept = Scratch(dir().join(format!("bambu-{}.part", rand_hex(8))));
        let no_room = |_| "This device has no room to keep the file while it is read.".to_string();
        let mut out = File::create(&kept.0).map_err(no_room)?;
        let mut f = self.storage()?;
        let r = f.fetch(&real, &mut out, &|_| {});
        f.bye();
        r?;
        drop(out);
        let mut file = File::open(&kept.0).map_err(no_room)?;
        if !is_3mf(&real) {
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            return Ok((Box::new(Unpacked { r: Box::new(file), _file: kept }), len));
        }
        let all = threemf::entries(&mut file)?;
        let (_, e) = threemf::plate(&all, plate).ok_or("This 3MF file has not been sliced, so there is no path to draw. In the slicer, slice the plate and export it as a sliced file.")?;
        let size = e.size;
        Ok((Box::new(Unpacked { r: threemf::open(file, e)?, _file: kept }), size))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        if self.c.key.is_empty() {
            return Err(NEED_CODE.into());
        }
        let port = self.side_port(6000, 2);
        let feed = {
            let mut g = FEEDS.lock().unwrap();
            let m = g.get_or_insert_with(HashMap::new);
            let key = format!("{}|{port}|{}", self.c.host, self.c.key);
            match m.get(&key).filter(|f| f.ended.lock().unwrap().is_none()) {
                Some(f) => f.clone(),
                None => {
                    let f = Arc::new(Feed { last: Mutex::new(None), cv: Condvar::new(), used: Mutex::new(Instant::now()), ended: Mutex::new(None) });
                    m.insert(key, f.clone());
                    let (tls, code, f2) = (Tls::new(&self.c.host, &self.serial(), true)?, self.c.key.clone(), f.clone());
                    std::thread::spawn(move || feed_loop(tls, port, code, f2));
                    f
                }
            }
        };
        *feed.used.lock().unwrap() = Instant::now();
        let fresh = |l: &Option<(Instant, Vec<u8>)>| matches!(l, Some((at, _)) if at.elapsed() < Duration::from_secs(6));
        let g = feed.last.lock().unwrap();
        let (g, _) = feed.cv.wait_timeout_while(g, Duration::from_secs(9), |l| !fresh(l) && feed.ended.lock().unwrap().is_none()).unwrap();
        if let Some((_, pic)) = g.as_ref().filter(|_| fresh(&g)) {
            return Ok(cam::Src::Bytes(pic.clone()));
        }
        drop(g);
        let why = feed.ended.lock().unwrap().clone().unwrap_or_default();
        if !why.is_empty() {
            return Err(why);
        }
        // nothing on that port: the models with a video camera, or none at all
        let video = self.session().ok().map(|s| self.heard(&s)).map_or(false, |p| p["ipcam"]["rtsp_url"].as_str().map_or(false, |u| !u.is_empty()));
        Err(if video {
            "This model's camera sends a kind of video Fleet cannot show yet. A USB camera on a computer nearby works: pick one in the printer's settings in Fleet.".into()
        } else {
            "No camera answered on this printer. If it has one, check that it is turned on in the printer's settings; a USB camera on a computer nearby works too.".into()
        })
    }
}

// ---------------------------------------------------------------- finding these printers

/// What answers on this port, if it is one of these printers: its certificate says so, and which.
pub(crate) fn probe(host: &str, port: u16) -> Option<Value> {
    let tls = Tls::new(host, "", false).ok()?;
    drop(tls.open(port, 3).ok()?);
    let seen = tls.seen()?;
    let who = seen.issuer.to_ascii_lowercase();
    if !(who.contains("bbl") || who.contains("bambu")) {
        return None;
    }
    Some(crate::discover::entry("bambu", host, port, "", "Bambu Lab", &seen.cn, true))
}

/// One announcement, as these printers broadcast them every few seconds.
fn announced(text: &str, from: &str) -> Option<Value> {
    if !text.to_ascii_lowercase().contains("bambulab-com:device:3dprinter") {
        return None;
    }
    let field = |name: &str| text.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string())).unwrap_or_default();
    let serial = field("USN");
    if serial.is_empty() || !serial.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    // where it is: an address (the tests' pretend printer adds its port)
    let location = field("Location");
    let (host, port) = match location.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h.to_string(), p.parse().unwrap_or(8883)),
        _ => (location, 8883),
    };
    let host = if crate::host_ok(&host) { host } else { from.to_string() };
    let code = field("DevModel.bambu.com");
    let model = code_name(&code).map(String::from).unwrap_or(code);
    let name = field("DevName.bambu.com");
    Some(crate::discover::entry("bambu", &host, port, if name.is_empty() { "Bambu Lab printer" } else { &name }, &model, &serial, true))
}

/// Listens for these printers' announcements until `done()` says enough, at most `wait`.
pub(crate) fn listen(wait: Duration, done: &dyn Fn(&[Value]) -> bool) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    // (for tests: another place to listen than the port the printers broadcast to)
    let at = std::env::var("FLEET_PRINTER_SSDP").unwrap_or_else(|_| "0.0.0.0:2021".into());
    let Ok(s) = UdpSocket::bind(&at) else { return found };
    let _ = s.set_read_timeout(Some(Duration::from_millis(150)));
    let (began, mut buf) = (Instant::now(), [0u8; 4096]);
    while began.elapsed() < wait && !done(&found) {
        let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
        let Some(e) = announced(&String::from_utf8_lossy(&buf[..n]), &from.ip().to_string()) else { continue };
        if !found.iter().any(|f| f["id"] == e["id"]) {
            found.push(e);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printing() -> Value {
        json!({"command": "push_status", "gcode_state": "RUNNING", "mc_percent": 42, "mc_remaining_time": 37, "layer_num": 50, "total_layer_num": 120, "stg_cur": 0,
            "nozzle_temper": 219.5, "nozzle_target_temper": 220, "bed_temper": 59.8, "bed_target_temper": 60, "chamber_temper": 38,
            "subtask_name": "Bracket", "gcode_file": "/data/Metadata/plate_2.gcode", "print_error": 0, "gcode_start_time": "0"})
    }

    #[test]
    fn the_address_a_print_is_started_with() {
        for old in ["X1 Carbon", "X1E", "X1", "P1P", "P1S", "A1", "A1 mini"] {
            assert_eq!(print_address(old, "/cache/a b.gcode.3mf"), "file:///sdcard/cache/a b.gcode.3mf", "{old}");
        }
        for new in ["P2S", "H2D", "H2S", "A2", "X2D", ""] {
            assert_eq!(print_address(new, "/a.gcode.3mf"), "ftp:///a.gcode.3mf", "{new}");
        }
    }

    #[test]
    fn a_print_in_fleets_words() {
        let u = unify(&printing(), &json!([{"name": "ota", "product_name": "Bambu Lab P1S"}]));
        assert_eq!((u["state"].as_str(), u["stateText"].as_str(), u["file"].as_str()), (Some("printing"), Some("Printing"), Some("Bracket")));
        assert_eq!((u["layer"].as_u64(), u["layers"].as_u64(), u["left"].as_u64()), (Some(50), Some(120), Some(37 * 60)));
        assert!((u["progress"].as_f64().unwrap() - 0.42).abs() < 1e-9);
        assert_eq!(u["path"], "job|2|/data/Metadata/plate_2.gcode|Bracket");
        assert_eq!((u["model"].as_str(), u["name"].as_str()), (Some("P1S"), Some("Bambu Lab P1S")));
        assert_eq!(u["temps"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Nozzle", "Bed", "Chamber"]);
        assert_eq!((u["caps"]["control"].as_bool(), u["note"].as_str()), (Some(true), Some("")));
        let mut p = printing();
        p["stg_cur"] = json!(2);
        assert_eq!(unify(&p, &Value::Null)["stateText"], "Heating the bed");
        p["gcode_state"] = json!("PAUSE");
        p["stg_cur"] = json!(6);
        assert_eq!((unify(&p, &Value::Null)["state"].as_str(), unify(&p, &Value::Null)["stateText"].as_str()), (Some("paused"), Some("Out of filament")));
    }

    #[test]
    fn the_other_states() {
        let st = |gs: &str, err: i64| unify(&json!({"gcode_state": gs, "print_error": err, "subtask_name": "x", "mc_percent": 30}), &Value::Null);
        assert_eq!(st("IDLE", 0)["state"], "idle");
        assert_eq!((st("IDLE", 0)["file"].as_str(), st("IDLE", 0)["path"].as_str()), (Some(""), Some("")));
        assert_eq!((st("FINISH", 0)["state"].as_str(), st("FINISH", 0)["progress"].as_f64()), (Some("finished"), Some(1.0)));
        assert_eq!(st("FAILED", 0x0300_400C)["state"], "cancelled");
        let failed = st("FAILED", 0x0500_4003);
        assert_eq!(failed["state"], "error");
        assert_eq!(st("PREPARE", 0)["stateText"], "Getting ready");
        let odd = st("RUNNING", 0x0700_8011);
        assert!(odd["msg"].as_str().unwrap().contains("0700_8011"), "{odd}");
        assert_eq!(unify(&json!({}), &Value::Null)["state"], "idle");
    }

    #[test]
    fn newer_firmware_packs_temperatures() {
        let p = json!({"gcode_state": "IDLE", "device": {"extruder": {"info": [{"id": 0, "temp": (220 << 16) | 215}, {"id": 1, "temp": 30}]}, "bed": {"info": {"temp": (60 << 16) | 58}}, "ctc": {"info": {"temp": 41}}}});
        let u = unify(&p, &Value::Null);
        let t: Vec<(&str, f64, f64)> = u["temps"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["actual"].as_f64().unwrap(), t["target"].as_f64().unwrap())).collect();
        assert_eq!(t, [("Right nozzle", 215.0, 220.0), ("Left nozzle", 30.0, 0.0), ("Bed", 58.0, 60.0), ("Chamber", 41.0, 0.0)]);
    }

    #[test]
    fn says_when_it_may_only_watch() {
        assert!(watch_only(&json!({"fun": "3EC1AFFF9CFF"})) && !watch_only(&json!({"fun": "3EC18FFF9CFF"})));
        assert!(watch_only(&json!({"fun": "", "flag3": 0x10})) && !watch_only(&json!({"flag3": 0x1_0000})) && !watch_only(&json!({})));
        let u = unify(&json!({"gcode_state": "IDLE", "fun": "20000000"}), &Value::Null);
        assert_eq!(u["caps"]["control"], false);
        assert!(u["note"].as_str().unwrap().contains("Developer Mode"));
    }

    #[test]
    fn the_names_a_jobs_file_may_have() {
        assert_eq!(job_names("Clamshell Parts Box", "/data/Metadata/plate_1.gcode"), ["Clamshell Parts Box.gcode.3mf", "Clamshell Parts Box.3mf"]);
        assert_eq!(job_names("36mm", "36mm.gcode.3mf"), ["36mm.gcode.3mf", "36mm.3mf"]);
        assert_eq!(job_names("Cube + Cube", "Cube + Cube.3mf")[0], "Cube + Cube.3mf");
        // what a file name cannot hold is stored as its number
        assert!(job_names("Hase / Osterhase", "").contains(&"Hase 2f Osterhase.gcode.3mf".to_string()));
        assert_eq!(job_names("part.gcode.3mf", ""), ["part.gcode.3mf"]);
        assert_eq!(plate_of(&json!({"gcode_file": "/data/Metadata/plate_3.gcode"})), 3);
        assert_eq!(plate_of(&json!({"gcode_file": "x.3mf", "plate_idx": 2})), 2);
    }

    #[test]
    fn only_newer_values_replace_older_ones() {
        let mut all = json!({"gcode_state": "RUNNING", "mc_percent": 10, "ipcam": {"ipcam_dev": "1", "rtsp_url": "disable"}, "hms": [1, 2]});
        merge(&mut all, &json!({"mc_percent": 11, "ipcam": {"rtsp_url": "rtsps://x"}, "hms": []}));
        assert_eq!(all, json!({"gcode_state": "RUNNING", "mc_percent": 11, "ipcam": {"ipcam_dev": "1", "rtsp_url": "rtsps://x"}, "hms": []}));
    }

    #[test]
    fn reads_an_announcement() {
        let text = "NOTIFY * HTTP/1.1\r\nHost: 239.255.255.250:1990\r\nServer: UPnP/1.0\r\nLocation: 192.168.1.77\r\nNT: urn:bambulab-com:device:3dprinter:1\r\nNTS: ssdp:alive\r\nUSN: 01P00A000000001\r\nDevModel.bambu.com: C12\r\nDevName.bambu.com: Workshop\r\nDevConnect.bambu.com: lan\r\n\r\n";
        let e = announced(text, "192.168.1.99").unwrap();
        assert_eq!((e["printer"].as_str(), e["host"].as_str(), e["port"].as_u64(), e["name"].as_str(), e["model"].as_str(), e["id"].as_str(), e["needsKey"].as_bool()), (Some("bambu"), Some("192.168.1.77"), Some(8883), Some("Workshop"), Some("P1S"), Some("01P00A000000001"), Some(true)));
        assert!(announced("NOTIFY * HTTP/1.1\r\nNT: upnp:rootdevice\r\nUSN: x\r\n\r\n", "10.0.0.1").is_none());
        // an address that is no address: where the announcement came from is used
        let odd = announced(&text.replace("192.168.1.77", "http://evil/x"), "192.168.1.99").unwrap();
        assert_eq!(odd["host"], "192.168.1.99");
    }
}
