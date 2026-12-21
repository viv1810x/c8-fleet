//! Elegoo printers that speak SDCP: the Centauri Carbon, and the Saturn and Mars resin printers with
//! a network port. The printer keeps one WebSocket open and sends its state over it; requests go the
//! same way and are answered by number. Files are sent with ordinary HTTP, a megabyte at a time.
//!
//! One connection per printer is kept while it is being asked things, and closed when it is not.
use crate::{base_name, cache_get, cache_put, cam, dir, http::{multipart, Http}, is_gcode, now_secs, offline, parent_of, rand_hex, Cfg, Driver, R};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Cursor, ErrorKind, Read, Seek, SeekFrom},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use tungstenite::Message;

#[derive(Default)]
struct Shared {
    up: bool,
    gone: bool,
    error: String,
    status: Option<(Instant, Value)>,
    attrs: Option<Value>,
    answers: HashMap<String, Value>,
    id: String,
}

struct Session {
    sh: Mutex<Shared>,
    cv: Condvar,
    tx: Mutex<mpsc::Sender<String>>,
    used: Mutex<Instant>,
}

static SESSIONS: Mutex<Option<HashMap<String, Arc<Session>>>> = Mutex::new(None);

const LOST: &str = "The connection to the printer was lost.";

fn handle(s: &Session, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return };
    let topic = v["Topic"].as_str().unwrap_or("");
    let mut g = s.sh.lock().unwrap();
    if let Some(id) = v["MainboardID"].as_str().or(v["Data"]["MainboardID"].as_str()).filter(|i| !i.is_empty()) {
        g.id = id.to_string();
    }
    let part = |k: &str| if v[k].is_object() { v[k].clone() } else { v["Data"][k].clone() };
    if topic.starts_with("sdcp/response/") {
        if g.answers.len() > 64 {
            g.answers.clear();
        }
        g.answers.insert(v["Data"]["RequestID"].as_str().unwrap_or("").to_string(), v["Data"]["Data"].clone());
    } else if part("Status").is_object() {
        g.status = Some((Instant::now(), part("Status")));
    } else if part("Attributes").is_object() {
        g.attrs = Some(part("Attributes"));
    }
    s.cv.notify_all();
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
    // a name may stand for several addresses: the first that answers is the one
    let addrs: Vec<_> = (host.as_str(), port).to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
    let Some(tcp) = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(4)).ok()) else { return end(&unreachable) };
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok((mut ws, _)) = tungstenite::client(format!("ws://{host}:{port}/websocket"), tcp) else {
        return end("Something answers at that address, but not the way an Elegoo printer does. Check the address, and that the printer's software is up to date.");
    };
    // short waits from here on, so that requests waiting to go out are not held up by reading
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(120)));
    s.sh.lock().unwrap().up = true;
    s.cv.notify_all();
    let mut pinged = Instant::now();
    loop {
        while let Ok(m) = rx.try_recv() {
            if ws.send(Message::text(m)).is_err() {
                return end(LOST);
            }
        }
        if pinged.elapsed() > Duration::from_secs(10) {
            pinged = Instant::now();
            if ws.send(Message::text("ping")).is_err() {
                return end(LOST);
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => handle(&s, t.as_str()),
            Ok(Message::Close(_)) => return end("The printer closed the connection. Too many apps may be connected to it at once."),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return end(LOST),
        }
        if s.used.lock().unwrap().elapsed() > Duration::from_secs(25) {
            let _ = ws.close(None);
            let _ = ws.flush();
            return end(LOST);
        }
    }
}

fn session(c: &Cfg) -> Result<Arc<Session>, String> {
    let port = if c.port == 0 { 3030 } else { c.port };
    let s = {
        let mut g = SESSIONS.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        let key = format!("{}|{port}", c.host);
        match m.get(&key).filter(|s| !s.sh.lock().unwrap().gone) {
            Some(s) => s.clone(),
            None => {
                let (tx, rx) = mpsc::channel();
                let s = Arc::new(Session { sh: Mutex::new(Shared { id: c.id.clone(), ..Default::default() }), cv: Condvar::new(), tx: Mutex::new(tx), used: Mutex::new(Instant::now()) });
                m.insert(key, s.clone());
                let (host, s2) = (c.host.clone(), s.clone());
                std::thread::spawn(move || run(host, port, s2, rx));
                s
            }
        }
    };
    *s.used.lock().unwrap() = Instant::now();
    let err = {
        let g = s.sh.lock().unwrap();
        let (g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(11), |sh| !sh.up && !sh.gone).unwrap();
        if g.up && !g.gone {
            None
        } else {
            Some(if g.error.is_empty() { format!("Cannot reach the printer at {}.", c.host) } else { g.error.clone() })
        }
    };
    match err {
        None => Ok(s),
        Some(e) => Err(e),
    }
}

/// What a request's answer number means, where it means something went wrong.
fn ack(cmd: u32, a: &Value) -> Result<(), String> {
    let n = a["Ack"].as_i64().unwrap_or(0);
    if n == 0 {
        return Ok(());
    }
    Err(match (cmd, n) {
        (128, 1) => "The printer is busy and cannot start a print right now.".into(),
        (128, 2) => "The printer cannot find that file.".into(),
        (128, 3) => "The file arrived damaged on the printer. Send it again.".into(),
        (128, 4) => "The printer could not read that file.".into(),
        (128, 5) => "That file was sliced for a different screen resolution than this printer's.".into(),
        (128, 6) => "The printer does not know that kind of file.".into(),
        (128, 7) => "That file was sliced for a different printer model.".into(),
        (129, _) => "The printer could not pause right now.".into(),
        (130, _) => "The printer could not stop right now.".into(),
        (131, _) => "The printer could not continue right now.".into(),
        (258, _) => "The printer could not list that folder.".into(),
        (259, _) => "The printer could not delete that.".into(),
        (386, 1) => "Too many apps are watching the printer's camera already.".into(),
        (386, 2) => "This printer has no camera, or it is not plugged in.".into(),
        (386, _) => "The printer could not turn its camera on.".into(),
        (_, n) => format!("The printer refused that (answer {n})."),
    })
}

fn stage_name(fdm: bool, code: i64) -> &'static str {
    match (fdm, code) {
        (_, 1) => "Homing",
        (_, 10) => "Checking the file",
        (true, 11) => "Checking the printer",
        (true, 12) => "Resuming",
        (true, 15) => "Levelling the bed",
        (true, 16) => "Heating up",
        (true, 17) => "Measuring vibration",
        (true, 23) => "Loading filament",
        (true, 24..=26) => "Unloading filament",
        _ => "Printing",
    }
}

/// The printer's own words for its state, in Fleet's.
fn unify(st: &Value, at: &Value) -> Value {
    let pi = &st["PrintInfo"];
    let num = |v: &Value| v.as_f64().unwrap_or(0.0);
    let machine: Vec<i64> = match &st["CurrentStatus"] {
        Value::Array(a) => a.iter().filter_map(|x| x.as_i64()).collect(),
        v => v.as_i64().into_iter().collect(),
    };
    let model = at["MachineName"].as_str().unwrap_or("");
    let low = model.to_ascii_lowercase();
    let fdm = st.get("TempOfNozzle").is_some() || st.get("TempOfHotbed").is_some() || low.contains("centauri") || low.contains("neptune");
    let code = pi["Status"].as_i64().unwrap_or(0);
    let working = machine.contains(&1);
    let (state, text) = match code {
        5 => ("paused", "Pausing"),
        6 => ("paused", "Paused"),
        7 => ("printing", "Stopping"),
        8 if !working => ("cancelled", "Stopped"),
        9 if !working => ("finished", "Finished"),
        14 if fdm => ("error", "Error"),
        0 if !working => match machine.first() {
            Some(2) => ("busy", "Receiving a file"),
            Some(3) | Some(4) => ("busy", "Testing"),
            _ => ("idle", "Ready"),
        },
        c => ("printing", stage_name(fdm, c)),
    };
    let (cur, tot) = (num(&pi["CurrentLayer"]), num(&pi["TotalLayer"]));
    // the Centauri counts time in seconds, the resin printers in thousandths
    let div = if fdm { 1.0 } else { 1000.0 };
    let (ct, tt) = (num(&pi["CurrentTicks"]) / div, num(&pi["TotalTicks"]) / div);
    let progress = if state == "finished" {
        1.0
    } else if let Some(p) = pi["Progress"].as_f64() {
        p / 100.0
    } else if tot > 0.0 {
        cur / tot
    } else if tt > 0.0 {
        ct / tt
    } else {
        0.0
    };
    let mut temps = Vec::new();
    let mut temp = |name: &str, k: &str, kt: &str, always: bool| {
        if st[k].is_number() && (always || num(&st[k]) > 0.0 || num(&st[kt]) > 0.0) {
            temps.push(json!({"name": name, "actual": num(&st[k]), "target": num(&st[kt])}));
        }
    };
    if fdm {
        temp("Nozzle", "TempOfNozzle", "TempTargetNozzle", true);
        temp("Bed", "TempOfHotbed", "TempTargetHotbed", true);
    } else {
        temp("UV light", "TempOfUVLED", "-", false);
    }
    temp("Chamber", "TempOfBox", "TempTargetBox", false);
    let err = pi["ErrorNumber"].as_i64().unwrap_or(0);
    let name = pi["Filename"].as_str().unwrap_or("");
    let active = matches!(state, "printing" | "paused");
    json!({
        "online": true, "state": state, "stateText": text,
        "msg": if err != 0 && (state == "error" || active) { format!("The printer reports problem number {err}. Look at its screen.") } else { String::new() },
        "file": base_name(name), "path": name, "progress": progress.clamp(0.0, 1.0),
        "elapsed": ct as u64, "left": if active { (tt - ct).max(0.0) as u64 } else { 0 },
        "layer": cur as u64, "layers": tot as u64, "filePos": 0, "fileSize": 0,
        "temps": temps, "name": at["Name"], "model": model,
        "caps": {"files": true, "upload": true, "control": true, "view": fdm, "delete": true, "camera": true, "folders": false, "layerOnly": !fdm},
    })
}

pub struct Sdcp {
    c: Cfg,
    port: u16,
}

impl Sdcp {
    pub fn new(c: &Cfg) -> Sdcp {
        Sdcp { c: c.clone(), port: if c.port == 0 { 3030 } else { c.port } }
    }

    /// The printer's number, which every request has to carry. Known from when the printer was
    /// found; otherwise the printer is asked.
    fn board(&self, s: &Session) -> Result<String, String> {
        let known = s.sh.lock().unwrap().id.clone();
        if !known.is_empty() {
            return Ok(known);
        }
        let id = (self.c.host.as_str(), 3000).to_socket_addrs().ok().and_then(|mut a| a.find(|x| x.is_ipv4())).map(|a| crate::discover::sdcp_ask(&[a], false, Duration::from_millis(1500))).and_then(|f| f.first().and_then(|e| e["id"].as_str().map(String::from))).unwrap_or_default();
        if id.is_empty() {
            return Err("The printer did not say which printer it is. Remove it from Fleet and add it again.".into());
        }
        s.sh.lock().unwrap().id = id.clone();
        Ok(id)
    }

    /// Sends a request; returns the number its answer will carry.
    fn post(&self, s: &Session, cmd: u32, data: Value) -> Result<String, String> {
        let id = self.board(s)?;
        let rid = rand_hex(16);
        let msg = json!({"Id": rand_hex(16), "Data": {"Cmd": cmd, "Data": data, "RequestID": rid, "MainboardID": id, "TimeStamp": now_secs(), "From": 0}, "Topic": format!("sdcp/request/{id}")});
        s.tx.lock().unwrap().send(msg.to_string()).map_err(|_| LOST.to_string())?;
        Ok(rid)
    }

    /// Sends a request and waits for its answer.
    fn ask(&self, cmd: u32, data: Value, secs: u64) -> Result<Value, String> {
        let s = session(&self.c)?;
        let rid = self.post(&s, cmd, data)?;
        let g = s.sh.lock().unwrap();
        let (mut g, _) = s.cv.wait_timeout_while(g, Duration::from_secs(secs), |sh| !sh.answers.contains_key(&rid) && !sh.gone).unwrap();
        match g.answers.remove(&rid) {
            Some(v) => Ok(v),
            None if g.gone => Err(if g.error.is_empty() { LOST.into() } else { g.error.clone() }),
            None => Err("The printer did not answer. Try again in a moment.".into()),
        }
    }

    fn fdm(&self) -> bool {
        cache_get(&format!("sdcp|{}|fdm", self.c.host), 86_400).and_then(|v| v.as_bool()).unwrap_or(true)
    }

    fn start_once(&self, path: &str) -> Result<i64, String> {
        let mut d = json!({"Filename": path, "StartLayer": 0});
        if self.fdm() {
            // the Centauri wants these said: no bed levelling first, the plate's usual side, no time-lapse
            d["Calibration_switch"] = json!(0);
            d["PrintPlatformType"] = json!(0);
            d["Tlp_Switch"] = json!(0);
        }
        Ok(self.ask(128, d, 10)?["Ack"].as_i64().unwrap_or(0))
    }
}

/// Where the G-code sent to this printer through Fleet is kept, so its model can be drawn (these
/// printers do not hand files back).
fn kept(c: &Cfg, path: &str) -> PathBuf {
    dir().join(format!("sdcp-{:x}.gcode", md5::compute(format!("{}|{}", c.host, base_name(path)))))
}

pub fn remember(c: &Cfg, on_printer: &str, staged: &Path) {
    if !is_gcode(on_printer) {
        return;
    }
    let _ = std::fs::copy(staged, kept(c, on_printer));
    // room for a dozen; the ones written longest ago go
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir()).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("sdcp-")).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    all.sort();
    while all.len() > 12 {
        let _ = std::fs::remove_file(all.remove(0).1);
    }
}

impl Driver for Sdcp {
    fn status(&self) -> R {
        let s = match session(&self.c) {
            Ok(s) => s,
            Err(e) => return Ok(offline(&e)),
        };
        let have = |sh: &Shared, since: Instant| matches!(&sh.status, Some((at, _)) if *at >= since);
        let recent = Instant::now().checked_sub(Duration::from_millis(1500)).unwrap_or_else(Instant::now);
        if !have(&s.sh.lock().unwrap(), recent) {
            let asked = Instant::now();
            self.post(&s, 0, json!({}))?;
            let g = s.sh.lock().unwrap();
            let _ = s.cv.wait_timeout_while(g, Duration::from_secs(4), |sh| !have(sh, asked) && !sh.gone).unwrap();
        }
        if s.sh.lock().unwrap().attrs.is_none() {
            self.post(&s, 1, json!({}))?;
            let g = s.sh.lock().unwrap();
            let _ = s.cv.wait_timeout_while(g, Duration::from_secs(2), |sh| sh.attrs.is_none() && !sh.gone).unwrap();
        }
        let g = s.sh.lock().unwrap();
        let Some((_, st)) = &g.status else {
            return if g.gone { Ok(offline(if g.error.is_empty() { LOST } else { &g.error })) } else { Err("The printer is there but did not say how it is. Try again in a moment.".into()) };
        };
        let out = unify(st, g.attrs.as_ref().unwrap_or(&Value::Null));
        cache_put(&format!("sdcp|{}|fdm", self.c.host), json!(out["caps"]["view"]));
        cache_put(&format!("sdcp|{}|usb", self.c.host), json!(g.attrs.as_ref().map_or(false, |a| a["UsbDiskStatus"].as_i64() == Some(1))));
        Ok(out)
    }

    fn files(&self, path: &str) -> R {
        let t = path.trim_matches('/');
        let p = if t.is_empty() { "/local".to_string() } else { format!("/{t}") };
        let a = self.ask(258, json!({"Url": p}), 10)?;
        ack(258, &a)?;
        let (mut dirs, mut files): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
        for f in a["FileList"].as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let full = if name.starts_with('/') { name.replace("//", "/") } else { format!("{p}/{name}") };
            let folder = f["type"].as_i64() == Some(0);
            let n = base_name(&full).to_string();
            let e = json!({"n": n, "d": folder, "s": f["FileSize"].as_u64().or(f["usedSize"].as_u64()).unwrap_or(0), "t": f["CreateTime"].as_u64().unwrap_or(0), "p": full, "k": !folder});
            if folder {
                dirs.push(e);
            } else {
                files.push(e);
            }
        }
        dirs.sort_by_key(|d| d["n"].as_str().unwrap_or("").to_lowercase());
        files.sort_by_key(|f| (std::cmp::Reverse(f["t"].as_u64().unwrap_or(0)), f["n"].as_str().unwrap_or("").to_lowercase()));
        if p == "/local" && cache_get(&format!("sdcp|{}|usb", self.c.host), 3600).and_then(|v| v.as_bool()) == Some(true) {
            dirs.push(json!({"n": "USB drive in the printer", "d": true, "s": 0, "t": 0, "p": "/usb", "fixed": true}));
        }
        dirs.extend(files);
        let parent = match p.as_str() {
            "/local" => Value::Null,
            "/usb" => json!(""),
            _ => parent_of(&p),
        };
        Ok(json!({"path": p, "parent": parent, "items": dirs, "readOnly": p.starts_with("/usb")}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        // right after a file arrives the printer is still checking it: give it a few tries
        let mut last = 0;
        for i in 0..5 {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(1500));
            }
            last = self.start_once(path)?;
            if last == 2 {
                // some printers want the bare name, some the whole path
                let other = if path.starts_with('/') { base_name(path).to_string() } else { format!("/local/{path}") };
                if self.start_once(&other)? == 0 {
                    return Ok(());
                }
            }
            if last != 1 && last != 2 {
                break;
            }
        }
        ack(128, &json!({"Ack": last}))
    }

    fn job(&self, what: &str) -> Result<(), String> {
        let cmd = match what {
            "pause" => 129,
            "resume" => 131,
            _ => 130,
        };
        ack(cmd, &self.ask(cmd, json!({}), 10)?)
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let d = match path.strip_suffix('/') {
            Some(folder) => json!({"FileList": [], "FolderList": [folder]}),
            None => json!({"FileList": [path], "FolderList": []}),
        };
        let a = self.ask(259, d, 10)?;
        ack(259, &a)?;
        if a["ErrData"].as_array().map_or(false, |e| !e.is_empty()) {
            return Err("The printer could not delete that. It may be the file being printed.".into());
        }
        let _ = std::fs::remove_file(kept(&self.c, path));
        Ok(())
    }

    fn upload(&self, file: &Path, name: &str, _dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        let mut f = std::fs::File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let total = f.metadata().map_err(|e| e.to_string())?.len();
        // the printer checks the whole file against this once the last piece is in
        let mut sum = md5::Context::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            sum.consume(&buf[..n]);
        }
        let sum = format!("{:x}", sum.compute());
        f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let h = Http::new(format!("http://{}:{}", self.c.host, self.port), 60);
        let (uuid, total_s) = (rand_hex(16), total.to_string());
        let mut off = 0u64;
        while off < total {
            let mut n = 0;
            while n < buf.len() {
                match f.read(&mut buf[n..]).map_err(|e| e.to_string())? {
                    0 => break,
                    k => n += k,
                }
            }
            if n == 0 {
                return Err("The file changed while it was being sent.".into());
            }
            let off_s = off.to_string();
            let (ctype, len, body) = multipart(&[("S-File-MD5", &sum), ("Check", "1"), ("Offset", &off_s), ("Uuid", &uuid), ("TotalSize", &total_s)], "File", name, Cursor::new(&buf[..n]), n as u64);
            let v = h.send("POST", "/uploadFile/upload", &ctype, len, body, &[]).map_err(|f| f.say(&self.c.host))?;
            if v["success"].as_bool() == Some(false) || v["code"].as_str().map_or(false, |c| c != "000000") {
                return Err("The printer did not take the file. Its storage may be full, or it is busy printing.".into());
            }
            off += n as u64;
            sent.store(off, Ordering::Relaxed);
        }
        let on_printer = format!("/local/{name}");
        if print {
            self.start(&on_printer)?;
        }
        Ok(on_printer)
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let f = std::fs::File::open(kept(&self.c, path)).map_err(|_| "This printer does not hand its files back, so Fleet can only draw models that were sent to the printer through Fleet.".to_string())?;
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        Ok((Box::new(f), len))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        let key = format!("sdcp|{}|video", self.c.host);
        let url = match cache_get(&key, 45).and_then(|v| v.as_str().map(String::from)) {
            Some(u) => u,
            None => {
                let a = self.ask(386, json!({"Enable": 1}), 8)?;
                ack(386, &a)?;
                let u = a["VideoUrl"].as_str().unwrap_or("").trim().to_string();
                cache_put(&key, json!(u));
                u
            }
        };
        if url.is_empty() {
            return Err("This printer has no camera, or it is not plugged in.".into());
        }
        if url.starts_with("rtsp:") {
            return Err("This printer's camera sends a kind of video Fleet cannot show yet. A USB camera on a computer nearby works: pick one in the printer's settings in Fleet.".into());
        }
        Ok(cam::Src::Urls(vec![if url.contains("://") { url } else { format!("http://{url}") }]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centauri_printing() {
        let st = json!({"CurrentStatus": [1], "TempOfNozzle": 219.6, "TempTargetNozzle": 220, "TempOfHotbed": 60.1, "TempTargetHotbed": 60, "TempOfBox": 31.5, "TempTargetBox": 0,
            "PrintInfo": {"Status": 13, "CurrentLayer": 42, "TotalLayer": 210, "CurrentTicks": 1200, "TotalTicks": 6000, "Progress": 21, "Filename": "benchy.gcode", "ErrorNumber": 0}});
        let u = unify(&st, &json!({"Name": "Centauri", "MachineName": "Centauri Carbon"}));
        assert_eq!((u["state"].as_str(), u["stateText"].as_str()), (Some("printing"), Some("Printing")));
        assert_eq!((u["layer"].as_u64(), u["layers"].as_u64(), u["elapsed"].as_u64(), u["left"].as_u64()), (Some(42), Some(210), Some(1200), Some(4800)));
        assert!((u["progress"].as_f64().unwrap() - 0.21).abs() < 1e-9);
        assert_eq!(u["temps"].as_array().unwrap().len(), 3);
        assert_eq!(u["caps"]["view"], true);
        // the firmware sits on a "something completed" number for much of a job: still printing
        let mut parked = st.clone();
        parked["PrintInfo"]["Status"] = json!(20);
        assert_eq!(unify(&parked, &Value::Null)["state"], "printing");
        parked["PrintInfo"]["Status"] = json!(16);
        assert_eq!(unify(&parked, &Value::Null)["stateText"], "Heating up");
        parked["PrintInfo"]["Status"] = json!(6);
        assert_eq!(unify(&parked, &Value::Null)["state"], "paused");
    }

    #[test]
    fn resin_printer() {
        let st = json!({"CurrentStatus": [1], "TempOfUVLED": 38.2, "PrintInfo": {"Status": 3, "CurrentLayer": 100, "TotalLayer": 400, "CurrentTicks": 600000, "TotalTicks": 2400000, "Filename": "tower.ctb"}});
        let u = unify(&st, &json!({"MachineName": "Saturn 4 Ultra"}));
        assert_eq!(u["state"], "printing");
        assert_eq!((u["elapsed"].as_u64(), u["left"].as_u64()), (Some(600), Some(1800)));
        assert!((u["progress"].as_f64().unwrap() - 0.25).abs() < 1e-9);
        assert_eq!((u["caps"]["view"].as_bool(), u["temps"][0]["name"].as_str()), (Some(false), Some("UV light")));
        let done = json!({"CurrentStatus": [0], "PrintInfo": {"Status": 9, "CurrentLayer": 400, "TotalLayer": 400, "Filename": "tower.ctb"}});
        let u = unify(&done, &json!({"MachineName": "Saturn 4 Ultra"}));
        assert_eq!((u["state"].as_str(), u["progress"].as_f64()), (Some("finished"), Some(1.0)));
        assert_eq!(unify(&json!({"CurrentStatus": [0], "PrintInfo": {"Status": 0}}), &Value::Null)["state"], "idle");
        assert_eq!(unify(&json!({"CurrentStatus": 2, "PrintInfo": {"Status": 0}}), &json!({"MachineName": "Mars 5"}))["stateText"], "Receiving a file");
    }

    #[test]
    fn answers_mean_something() {
        assert!(ack(128, &json!({"Ack": 0})).is_ok());
        assert!(ack(128, &json!({"Ack": 2})).unwrap_err().contains("cannot find"));
        assert!(ack(386, &json!({"Ack": 2})).unwrap_err().contains("no camera"));
        assert!(ack(999, &json!({"Ack": 5})).unwrap_err().contains("answer 5"));
    }
}
