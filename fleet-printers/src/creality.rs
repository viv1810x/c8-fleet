//! Creality printers that run the maker's own software: the K1 family, the Ender-3 V3 family and the
//! others its slicer finds on the network. The printer tells how it is over a WebSocket (port 9999),
//! in small messages that hold only what changed, and takes its commands there; files go and come
//! over plain HTTP (port 80). It asks for no key.
//!
//! Printers with the maker's newer system (the K2 family, the Hi) also run Moonraker, and Fleet uses
//! that where it is there. This is for the ones that offer nothing else.
use crate::{
    base_name, cam,
    discover::entry,
    http::{enc, multipart, Counting, Http},
    is_gcode, Cfg, Driver, R,
};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    io::{ErrorKind, Read},
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    sync::{atomic::AtomicU64, mpsc, Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tungstenite::Message;

const LOST: &str = "The connection to the printer was lost.";
const NOT_ONE: &str = "Something answers at that address, but not the way a Creality printer does. Check the address, and that the printer's software is up to date.";
const MIDDLE: &str = "The printer is in the middle of pausing, going on or stopping. Try again in a moment.";
const ONLY_GCODE: &str = "This printer prints G-code files (.gcode). Slice the model first, then send the G-code.";
const BUSY: &str = "The printer is busy with another print.";

type Told = Map<String, Value>;

/// A file on the printer, as its list gives it.
#[derive(Clone, Debug, PartialEq)]
struct Stored {
    path: String,
    name: String,
    size: u64,
    time: u64,
}

#[derive(Default)]
struct Shared {
    /// the printer has said how it is
    up: bool,
    gone: bool,
    error: String,
    /// everything the printer has said about itself, the newest value of each
    all: Told,
    files: Vec<Stored>,
    /// how many lists of files have come in
    lists: u64,
}

struct Session {
    sh: Mutex<Shared>,
    cv: Condvar,
    tx: Mutex<mpsc::Sender<String>>,
    used: Mutex<Instant>,
}

static SESSIONS: Mutex<Option<HashMap<String, Arc<Session>>>> = Mutex::new(None);

/// Numbers come as numbers or as text ("23.980000").
fn num(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|n: &f64| n.is_finite()).unwrap_or(0.0)
}

fn n_of(all: &Told, k: &str) -> f64 {
    all.get(k).map(num).unwrap_or(0.0)
}

fn s_of<'a>(all: &'a Told, k: &str) -> &'a str {
    all.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

/// The printer's own number for what it is doing: 0 between things, 1 printing, 2 finished, 3 failed,
/// 4 stopped (also after switching on), 5 paused; the newer system adds 6 pausing, 7 stopping,
/// 8 going on, 9 starting.
fn code(all: &Told) -> i64 {
    all.get("state").map(num).unwrap_or(-1.0) as i64
}

/// Is a print under way: printing, paused, or on its way from one to the other?
fn busy(all: &Told) -> bool {
    matches!(code(all), 1 | 5 | 6 | 7 | 8 | 9) || (code(all) == 0 && n_of(all, "deviceState") == 1.0)
}

/// The list of files the older way: one text, an entry per file ending in ";", its fields separated
/// by ":" (folder, name, bytes, layer height, time, filament, picture). A name may hold ":" itself:
/// the four numbers after it tell where it ends.
fn list_text(text: &str) -> Vec<Stored> {
    let is_num = |s: &&str| !s.is_empty() && s.parse::<f64>().is_ok();
    let mut out = Vec::new();
    for e in text.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let f: Vec<&str> = e.split(':').collect();
        if f.len() < 6 {
            continue;
        }
        let Some(i) = (2..=f.len() - 4).rev().find(|&i| f[i..i + 4].iter().all(is_num)) else { continue };
        let name = f[1..i].join(":");
        out.push(Stored { path: format!("{}/{name}", f[0].trim_end_matches('/')), name, size: f[i].parse::<f64>().unwrap_or(0.0) as u64, time: f[i + 2].parse::<f64>().unwrap_or(0.0) as u64 });
    }
    out
}

/// The list the newer way: an object per file.
fn list_objects(v: &Value) -> Vec<Stored> {
    let one = |e: &Value| {
        let path = e["path"].as_str().filter(|p| !p.is_empty())?;
        let name = e["name"].as_str().filter(|n| !n.is_empty()).unwrap_or_else(|| base_name(path));
        Some(Stored { path: path.to_string(), name: name.to_string(), size: num(&e["file_size"]) as u64, time: num(&e["create_time"]) as u64 })
    };
    v.as_array().into_iter().flatten().filter_map(one).collect()
}

/// Takes in one message. Returns what has to go back at once, if anything.
fn handle(s: &Session, text: &str) -> Option<&'static str> {
    let Ok(Value::Object(mut m)) = serde_json::from_str::<Value>(text) else { return None };
    // the printer asks whether anyone is there, and wants this very word back
    if m.get("ModeCode").and_then(|v| v.as_str()) == Some("heart_beat") {
        return Some("ok");
    }
    let mut g = s.sh.lock().unwrap();
    let listed = match (m.remove("retGcodeFileInfo2"), m.remove("retGcodeFileInfo")) {
        (Some(v), _) => Some(list_objects(&v)),
        (None, Some(v)) => Some(list_text(v["fileInfo"].as_str().unwrap_or(""))),
        _ => None,
    };
    if let Some(l) = listed {
        g.files = l;
        g.lists += 1;
    }
    for (k, v) in m {
        g.all.insert(k, v);
    }
    // (the newer system first says how many are connected; how the printer is comes right after)
    if g.all.contains_key("state") {
        g.up = true;
    }
    drop(g);
    s.cv.notify_all();
    None
}

fn ask_all() -> String {
    json!({"method": "get", "params": {"ReqPrinterPara": 1}}).to_string()
}

fn run(host: String, port: u16, s: Arc<Session>, rx: mpsc::Receiver<String>) {
    let end = |why: &str| {
        let mut g = s.sh.lock().unwrap();
        g.up = false;
        g.gone = true;
        if g.error.is_empty() {
            g.error = why.to_string();
        }
        s.cv.notify_all();
    };
    let unreachable = format!("Cannot reach the printer at {host}. Check that it is on and on the same network.");
    let addrs: Vec<_> = (host.as_str(), port).to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
    let Some(tcp) = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(4)).ok()) else { return end(&unreachable) };
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok((mut ws, _)) = tungstenite::client(format!("ws://{host}:{port}/"), tcp) else { return end(NOT_ONE) };
    // short waits from here on, so that requests waiting to go out are not held up by reading
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(150)));
    let (began, mut heard, mut asked) = (Instant::now(), Instant::now(), Instant::now());
    loop {
        while let Ok(m) = rx.try_recv() {
            if ws.send(Message::text(m)).is_err() {
                return end(LOST);
            }
        }
        let up = s.sh.lock().unwrap().up;
        // it says how it is by itself on connecting; one that does not, or has gone quiet, is asked
        if asked.elapsed() > Duration::from_secs(if up { 10 } else { 2 }) && heard.elapsed() > Duration::from_secs(if up { 10 } else { 1 }) {
            asked = Instant::now();
            if ws.send(Message::text(ask_all())).is_err() {
                return end(LOST);
            }
        }
        if !up && began.elapsed() > Duration::from_secs(7) {
            return end(NOT_ONE);
        }
        if heard.elapsed() > Duration::from_secs(40) {
            return end(LOST);
        }
        let text = match ws.read() {
            Ok(Message::Text(t)) => Some(t.as_str().to_string()),
            Ok(Message::Binary(b)) => Some(String::from_utf8_lossy(&b).into_owned()),
            Ok(Message::Close(_)) => return end("The printer closed the connection."),
            Ok(_) => None,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
            Err(_) => return end(LOST),
        };
        if let Some(t) = text {
            heard = Instant::now();
            if let Some(back) = handle(&s, &t) {
                if ws.send(Message::text(back)).is_err() {
                    return end(LOST);
                }
            }
        }
        if s.used.lock().unwrap().elapsed() > Duration::from_secs(45) {
            let _ = ws.close(None);
            let _ = ws.flush();
            return end(LOST);
        }
    }
}

/// The connection to this printer, made if there is none.
fn session(host: &str, port: u16) -> Result<Arc<Session>, String> {
    let s = {
        let mut g = SESSIONS.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        let key = format!("{host}|{port}");
        match m.get(&key).filter(|s| !s.sh.lock().unwrap().gone) {
            Some(s) => s.clone(),
            None => {
                m.retain(|_, s| !s.sh.lock().unwrap().gone);
                let (tx, rx) = mpsc::channel();
                let s = Arc::new(Session { sh: Mutex::new(Shared::default()), cv: Condvar::new(), tx: Mutex::new(tx), used: Mutex::new(Instant::now()) });
                m.insert(key, s.clone());
                let (host, s2) = (host.to_string(), s.clone());
                std::thread::spawn(move || run(host, port, s2, rx));
                s
            }
        }
    };
    *s.used.lock().unwrap() = Instant::now();
    let err = {
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(12), |sh| !sh.up && !sh.gone).unwrap();
        if g.up && !g.gone {
            None
        } else {
            Some(if g.error.is_empty() { format!("Cannot reach the printer at {host}.") } else { g.error.clone() })
        }
    };
    match err {
        None => Ok(s),
        Some(e) => Err(e),
    }
}

// ---------------------------------------------------------------- what the printer says, in Fleet's words

/// Some of these printers name themselves by the number of their board.
fn model_name(code: &str) -> String {
    let known = match code {
        "F001" => "Ender-3 V3",
        "F002" => "Ender-3 V3 Plus",
        "F003" => "CR-10 SE",
        "F004" => "Ender-5 Max",
        "F005" => "Ender-3 V3 KE",
        "F008" => "K2 Plus",
        "F012" => "K2 Pro",
        "F016" => "K2 SE",
        "F018" => "Hi",
        "F021" => "K2",
        other => other,
    };
    known.to_string()
}

/// A file's name as it is shown: what comes after the printer's G-code folder.
fn shown<'a>(path: &'a str, name: &'a str) -> &'a str {
    match path.find("/gcodes/") {
        Some(i) if path.len() > i + 8 => &path[i + 8..],
        _ => name,
    }
}

fn unify(all: &Told) -> Value {
    let get = |k: &str| n_of(all, k);
    let round = |x: f64| (x * 10.0).round() / 10.0;
    let (st, running) = (code(all), n_of(all, "deviceState") == 1.0);
    let path = s_of(all, "printFileName");
    let job = !path.is_empty();
    let (mut state, mut label) = match st {
        // (before the file's own lines the printer homes, cleans its nozzle and measures the bed)
        1 if (1.0..100.0).contains(&get("withSelfTest")) => ("printing", "Getting ready"),
        1 => ("printing", "Printing"),
        9 => ("printing", "Starting"),
        8 => ("printing", "Going on"),
        6 => ("printing", "Pausing"),
        5 => ("paused", "Paused"),
        7 => ("busy", "Stopping"),
        3 => ("error", "Failed"),
        2 if job => ("finished", "Finished"),
        4 if job => ("cancelled", "Stopped"),
        0 if running => ("busy", "Working"),
        _ => ("idle", "Ready"),
    };
    let errcode = match all.get("err") {
        Some(Value::Object(e)) => e.get("errcode").map(num).unwrap_or(0.0),
        Some(v) => num(v),
        None => 0.0,
    } as i64;
    let mut msg = String::new();
    if errcode != 0 {
        msg = format!("The printer reports a problem (number {errcode}). Look at its screen.");
        // (one that comes up during a print need not end it: the print's own state stays)
        if !matches!(state, "printing" | "paused") {
            (state, label) = ("error", "Error");
        }
    } else if st == 3 {
        msg = "The print failed. Look at the printer's screen.".into();
    }
    let active = matches!(state, "printing" | "paused" | "busy");
    let pct = all.get("printProgress").or_else(|| all.get("dProgress")).map(num).unwrap_or(0.0);
    let progress = if state == "finished" { 1.0 } else if job { (pct / 100.0).clamp(0.0, 1.0) } else { 0.0 };
    let mut temps = vec![
        json!({"name": "Nozzle", "actual": round(get("nozzleTemp")), "target": round(get("targetNozzleTemp"))}),
        json!({"name": "Bed", "actual": round(get("bedTemp0")), "target": round(get("targetBedTemp0"))}),
    ];
    if get("boxTemp") > 0.0 {
        temps.push(json!({"name": "Chamber", "actual": round(get("boxTemp")), "target": round(get("targetBoxTemp"))}));
    }
    json!({
        "online": true, "state": state, "stateText": label, "msg": msg,
        "file": if job { base_name(path) } else { "" }, "path": path, "progress": progress,
        "elapsed": if job { get("printJobTime").max(0.0) as u64 } else { 0 }, "left": if active { get("printLeftTime").max(0.0) as u64 } else { 0 },
        "layer": get("layer").max(0.0) as u64, "layers": get("TotalLayer").max(0.0) as u64, "filePos": 0, "fileSize": 0,
        "temps": temps, "name": s_of(all, "hostname"), "model": model_name(s_of(all, "model")),
        "caps": {"files": true, "upload": true, "control": true, "view": true, "delete": true, "camera": true, "folders": false, "layerOnly": false},
    })
}

// ---------------------------------------------------------------- the driver

pub struct Creality {
    c: Cfg,
    port: u16,
}

impl Creality {
    pub fn new(c: &Cfg) -> Creality {
        Creality { c: c.clone(), port: if c.port == 0 { 9999 } else { c.port } }
    }

    /// The printer's other services: its web server (port 80) and its camera (8080). A printer whose
    /// first port is not the usual one has them right after it (the pretend printer of the tests).
    fn side(&self, usual: u16, nth: u16) -> u16 {
        if self.port == 9999 {
            usual
        } else {
            self.port.saturating_add(nth)
        }
    }

    fn web(&self, secs: u64) -> Http {
        Http::new(format!("http://{}:{}", self.c.host, self.side(80, 1)), secs)
    }

    /// The connection, and what the printer has said about itself so far.
    fn told(&self) -> Result<(Arc<Session>, Told), String> {
        let s = session(&self.c.host, self.port)?;
        let all = s.sh.lock().unwrap().all.clone();
        Ok((s, all))
    }

    fn tell(&self, s: &Session, get: bool, params: Value) -> Result<(), String> {
        s.tx.lock().unwrap().send(json!({"method": if get { "get" } else { "set" }, "params": params}).to_string()).map_err(|_| LOST.to_string())
    }

    /// These printers do not answer a request: what they do about it shows in how they are. Waits for
    /// that; false when it did not come in time.
    fn until(&self, secs: u64, want: impl Fn(&Told) -> bool) -> bool {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(secs) {
            // (some close the connection once they have a request: it is made anew)
            match session(&self.c.host, self.port) {
                Ok(s) => {
                    let g = s.sh.lock().unwrap();
                    if want(&g.all) {
                        return true;
                    }
                    let _waited = s.cv.wait_timeout(g, Duration::from_millis(300)).unwrap();
                }
                Err(_) => std::thread::sleep(Duration::from_millis(300)),
            }
        }
        false
    }

    /// The files on the printer, asked for now.
    fn listing(&self) -> Result<Vec<Stored>, String> {
        let (s, _) = self.told()?;
        let before = s.sh.lock().unwrap().lists;
        self.tell(&s, true, json!({"reqGcodeFile": 1}))?;
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(8), |sh| sh.lists == before && !sh.gone).unwrap();
        if g.lists == before {
            return Err("The printer did not send its list of files. Try again in a moment.".into());
        }
        Ok(g.files.clone())
    }

    /// Where a file of this name is on the printer: as its list says, else where this kind keeps them.
    fn whole_path(&self, name: &str, listed: &[Stored], all: &Told) -> String {
        if let Some(f) = listed.iter().find(|f| f.name == name || shown(&f.path, &f.name) == name) {
            return f.path.clone();
        }
        // (the newer system says how many are connected, the older one does not)
        let root = if all.contains_key("connectionCount") { "/mnt/UDISK" } else { "/usr/data" };
        format!("{root}/printer_data/gcodes/{name}")
    }
}

impl Driver for Creality {
    fn status(&self) -> R {
        match self.told() {
            Ok((_, all)) => Ok(unify(&all)),
            Err(e) => Ok(crate::offline(&e)),
        }
    }

    fn files(&self, _path: &str) -> R {
        let mut all = self.listing()?;
        all.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.name.cmp(&b.name)));
        let items: Vec<Value> = all.iter().map(|f| json!({"n": shown(&f.path, &f.name), "d": false, "s": f.size, "t": f.time, "p": f.path, "k": is_gcode(&f.name)})).collect();
        Ok(json!({"path": "/", "parent": null, "items": items, "readOnly": false}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        if !is_gcode(path) {
            return Err(ONLY_GCODE.into());
        }
        let (s, all) = self.told()?;
        if busy(&all) {
            return Err(BUSY.into());
        }
        // the printer wants the whole path of the file, as its list gives it
        let listed = self.listing().unwrap_or_default();
        let path = if path.starts_with('/') && path[1..].contains('/') { path.to_string() } else { self.whole_path(path.trim_start_matches('/'), &listed, &all) };
        if !listed.is_empty() && !listed.iter().any(|f| f.path == path) {
            return Err("The printer cannot find that file.".into());
        }
        self.tell(&s, false, json!({"opGcodeFile": format!("printprt:{path}")}))?;
        let started = |a: &Told| matches!(code(a), 1 | 9) || (n_of(a, "deviceState") == 1.0 && s_of(a, "printFileName") == path);
        if self.until(15, started) {
            Ok(())
        } else {
            Err("The printer did not start the print. Look at its screen: it may be waiting for something.".into())
        }
    }

    fn job(&self, what: &str) -> Result<(), String> {
        let (_, all) = self.told()?;
        if !busy(&all) {
            return Err("Nothing is being printed.".into());
        }
        // between two states (pausing, going on, starting) the printer takes no request, and a stop sent
        // then has been seen to leave one stuck: wait for it to arrive first
        let settled = |a: &Told| matches!(code(a), 1 | 5) || !busy(a);
        if !settled(&all) && !self.until(12, settled) {
            return Err(MIDDLE.into());
        }
        let (s, all) = self.told()?;
        let (params, was, failed) = match (what, code(&all)) {
            ("pause", 1) => (json!({"pause": 1}), 1, "The printer did not pause."),
            ("resume", 5) => (json!({"pause": 0}), 5, "The printer did not go on."),
            ("cancel", st @ (1 | 5)) => (json!({"stop": 1}), st, "The printer did not stop."),
            ("pause", 5) => return Ok(()),
            ("resume", 1) => return Ok(()),
            _ if !busy(&all) => return Err("Nothing is being printed.".into()),
            _ => return Err("The printer cannot do that right now.".into()),
        };
        self.tell(&s, false, params)?;
        if self.until(10, |a| code(a) != was) {
            Ok(())
        } else {
            Err(failed.into())
        }
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let (s, all) = self.told()?;
        if busy(&all) && s_of(&all, "printFileName") == path {
            return Err("That file is being printed.".into());
        }
        let before = s.sh.lock().unwrap().lists;
        self.tell(&s, false, json!({"opGcodeFile": format!("deleteprt:{path}")}))?;
        // answered with the new list
        let after = {
            let g = s.sh.lock().unwrap();
            let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(6), |sh| sh.lists == before && !sh.gone).unwrap();
            (g.lists != before).then(|| g.files.clone())
        };
        match after.or_else(|| self.listing().ok()) {
            Some(l) if l.iter().any(|f| f.path == path) => Err("The printer did not delete the file.".into()),
            _ => Ok(()),
        }
    }

    fn upload(&self, file: &Path, name: &str, _dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        if !is_gcode(name) {
            return Err(ONLY_GCODE.into());
        }
        // (the maker's own slicer sends names without spaces; so does Fleet)
        let name = name.replace(' ', "_");
        let (_, all) = self.told()?;
        if print && busy(&all) {
            return Err(BUSY.into());
        }
        let f = std::fs::File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let (ctype, total, body) = multipart(&[], "file", &name, Counting { inner: f, sent }, len);
        // the printer's small computer may take a while to file a large upload away
        self.web(180).send_quiet("POST", &format!("/upload/{}", enc(&name, false)), &ctype, total, body).map_err(|f| f.say(&self.c.host))?;
        // where the printer put it: its list says so, a moment after the file has arrived
        let mut path = String::new();
        for i in 0..3 {
            let listed = self.listing().unwrap_or_default();
            path = self.whole_path(&name, &listed, &all);
            if listed.iter().any(|f| f.path == path) {
                break;
            }
            if i < 2 {
                std::thread::sleep(Duration::from_millis(700));
            }
        }
        if print {
            self.start(&path)?;
        }
        Ok(path)
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let name = shown(path, base_name(path));
        let resp = self.web(30).raw("GET", &format!("/downloads/gcode/{}", enc(name, false)), None, &[]).map_err(|f| match f.status {
            404 => "This printer did not hand the file back, so its model cannot be drawn here.".to_string(),
            _ => f.say(&self.c.host),
        })?;
        let len = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        let at = format!("http://{}:{}", self.c.host, self.side(8080, 2));
        Ok(cam::Src::Urls(vec![format!("{at}/?action=snapshot"), format!("{at}/?action=stream")]))
    }
}

/// Is there a Creality printer at this address? Its web server says which model it is, and how it
/// is, what it is called.
pub(crate) fn probe(host: &str, port: u16) -> Option<Value> {
    let c = Creality::new(&Cfg { host: host.to_string(), port, ..Default::default() });
    let info = c.web(3).json("GET", "/info", None).ok()?;
    let model = info["model"].as_str().filter(|m| !m.is_empty())?;
    let mac = info["mac"].as_str()?;
    let (_, all) = c.told().ok()?;
    Some(entry("creality", host, c.port, s_of(&all, "hostname"), &model_name(model), mac, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(v: Value) -> Told {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn the_older_list_of_files() {
        let l = list_text("/usr/data/printer_data/gcodes:square.gcode:8324:0.000000:1795904559:0:/tmp/creality/local_gcode/humbnail/square.png;/usr/data/printer_data/gcodes:a b: c.gcode:120:0.200000:1795904560:3783:;");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0], Stored { path: "/usr/data/printer_data/gcodes/square.gcode".into(), name: "square.gcode".into(), size: 8324, time: 1795904559 });
        assert_eq!((l[1].name.as_str(), l[1].size, l[1].time), ("a b: c.gcode", 120, 1795904560));
        assert!(list_text("").is_empty() && list_text("nonsense;").is_empty());
    }

    #[test]
    fn the_newer_list_of_files() {
        let l = list_objects(&json!([{"name": "block.gcode", "path": "/mnt/UDISK/printer_data/gcodes/block.gcode", "file_size": 610666, "create_time": 1750325216}, {"name": "no path"}]));
        assert_eq!(l, vec![Stored { path: "/mnt/UDISK/printer_data/gcodes/block.gcode".into(), name: "block.gcode".into(), size: 610666, time: 1750325216 }]);
        assert_eq!(shown("/mnt/UDISK/printer_data/gcodes/sub/block.gcode", "block.gcode"), "sub/block.gcode");
        assert_eq!(shown("/elsewhere/block.gcode", "block.gcode"), "block.gcode");
    }

    #[test]
    fn a_print_in_fleets_words() {
        let mut a = told(json!({"state": 1, "deviceState": 1, "printFileName": "/usr/data/printer_data/gcodes/cube.gcode", "printProgress": 42, "layer": 50, "TotalLayer": 120,
            "printJobTime": 600, "printLeftTime": 900, "nozzleTemp": "219.530000", "targetNozzleTemp": 220, "bedTemp0": "59.980000", "targetBedTemp0": 60, "boxTemp": 0,
            "err": {"errcode": 0, "key": 0}, "hostname": "K1C-12AB", "model": "K1C", "withSelfTest": 0}));
        let u = unify(&a);
        assert_eq!((u["state"].as_str(), u["stateText"].as_str(), u["file"].as_str()), (Some("printing"), Some("Printing"), Some("cube.gcode")));
        assert_eq!((u["layer"].as_u64(), u["layers"].as_u64(), u["elapsed"].as_u64(), u["left"].as_u64()), (Some(50), Some(120), Some(600), Some(900)));
        assert!((u["progress"].as_f64().unwrap() - 0.42).abs() < 1e-9);
        assert_eq!(u["temps"], json!([{"name": "Nozzle", "actual": 219.5, "target": 220.0}, {"name": "Bed", "actual": 60.0, "target": 60.0}]));
        assert_eq!((u["name"].as_str(), u["model"].as_str()), (Some("K1C-12AB"), Some("K1C")));
        a.insert("withSelfTest".into(), json!(3));
        assert_eq!(unify(&a)["stateText"], "Getting ready");
        // a problem that comes up during a print does not end it
        a.insert("err".into(), json!({"errcode": 500, "key": 116}));
        let u = unify(&a);
        assert_eq!(u["state"], "printing");
        assert!(u["msg"].as_str().unwrap().contains("500"));
    }

    #[test]
    fn the_other_states() {
        let with = |st: i64, dev: i64, file: &str| unify(&told(json!({"state": st, "deviceState": dev, "printFileName": file, "printProgress": 100, "model": "F005"})));
        let name = "/usr/data/printer_data/gcodes/a.gcode";
        assert_eq!(with(4, 0, "")["state"], "idle");
        assert_eq!(with(4, 0, "")["model"], "Ender-3 V3 KE");
        assert_eq!(with(4, 0, name)["state"], "cancelled");
        assert_eq!((with(2, 0, name)["state"].as_str(), with(2, 0, name)["progress"].as_f64()), (Some("finished"), Some(1.0)));
        assert_eq!(with(5, 1, name)["state"], "paused");
        assert_eq!((with(0, 1, name)["state"].as_str(), with(0, 1, name)["stateText"].as_str()), (Some("busy"), Some("Working")));
        assert_eq!(with(0, 0, "")["state"], "idle");
        assert_eq!(with(3, 0, name)["state"], "error");
        for (st, text) in [(9, "Starting"), (8, "Going on"), (6, "Pausing")] {
            assert_eq!((with(st, 1, name)["state"].as_str(), with(st, 1, name)["stateText"].as_str()), (Some("printing"), Some(text)));
        }
        assert_eq!(with(7, 1, name)["stateText"], "Stopping");
        let failed = unify(&told(json!({"state": 4, "deviceState": 0, "printFileName": "", "err": {"errcode": 2000, "key": 3}})));
        assert_eq!((failed["state"].as_str(), failed["stateText"].as_str()), (Some("error"), Some("Error")));
    }

    #[test]
    fn what_counts_as_busy() {
        let t = |st: i64, dev: i64| told(json!({"state": st, "deviceState": dev}));
        assert!(busy(&t(1, 1)) && busy(&t(5, 1)) && busy(&t(0, 1)) && busy(&t(9, 0)));
        assert!(!busy(&t(0, 0)) && !busy(&t(4, 0)) && !busy(&t(2, 0)));
    }
}
