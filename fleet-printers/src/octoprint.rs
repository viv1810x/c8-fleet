//! Printers behind OctoPrint. Paths start with where the file is: `local/...` (OctoPrint's own
//! storage) or the card in the printer, which OctoPrint 1 calls `sdcard/...` and OctoPrint 2 `printer/...`.
use crate::{
    cached, cam,
    http::{enc, multipart, Counting, Fail, Http},
    locked, offline, parent_of, Cfg, Driver, R,
};
use serde_json::{json, Value};
use std::{io::Read, path::Path, sync::atomic::AtomicU64};

pub struct Octo {
    h: Http,
    base: String,
    key: String,
    host: String,
    tag: String,
}

fn http(base: &str, key: &str, secs: u64) -> Http {
    let h = Http::new(base.to_string(), secs);
    if key.is_empty() {
        h
    } else {
        h.with("X-Api-Key", key)
    }
}

fn caps() -> Value {
    json!({"files": true, "upload": true, "control": true, "view": true, "delete": true, "camera": true, "folders": true})
}

const KEY_MSG: &str = "The print server did not accept the key. Let Fleet ask for a new one, or paste one from the print server's settings (Application Keys).";

/// `local/sub/file.gcode` to ("local", "sub/file.gcode").
fn split(path: &str) -> Result<(&str, &str), String> {
    let p = path.trim_matches('/');
    let (origin, sub) = match p.split_once('/') {
        Some((o, s)) => (o, s),
        None if p.is_empty() => ("local", ""),
        None => (p, ""),
    };
    if !matches!(origin, "local" | "sdcard" | "printer") {
        return Err("That folder is not on this printer".into());
    }
    Ok((origin, sub))
}

/// What OctoPrint calls the printer's state, in Fleet's words.
fn state_of(text: &str, done: bool) -> (&'static str, String) {
    let t = text.to_ascii_lowercase();
    let has = |s: &str| t.starts_with(s);
    if has("printing") || has("starting") || has("finishing") || has("resuming") {
        ("printing", "Printing".into())
    } else if has("pausing") || has("paused") {
        ("paused", if has("pausing") { "Pausing" } else { "Paused" }.into())
    } else if has("cancelling") {
        ("printing", "Cancelling".into())
    } else if has("operational") {
        if done {
            ("finished", "Finished".into())
        } else {
            ("idle", "Ready".into())
        }
    } else if has("offline") || has("closed") {
        ("offline", "Not connected".into())
    } else if has("error") {
        ("error", "Error".into())
    } else {
        ("busy", if text.is_empty() { "Busy".into() } else { text.chars().take(40).collect() })
    }
}

impl Octo {
    pub fn new(c: &Cfg) -> Octo {
        let port = if c.port == 0 { 80 } else { c.port };
        let base = format!("http://{}:{port}", c.host);
        Octo { h: http(&base, &c.key, 10), key: c.key.clone(), host: c.host.clone(), tag: format!("octo|{}|{port}", c.host), base }
    }

    fn say(&self, f: Fail) -> String {
        match f.status {
            401 | 403 => KEY_MSG.into(),
            409 => {
                let m = serde_json::from_str::<Value>(&f.text).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_default();
                if m.is_empty() {
                    "The printer is not ready for that right now. It may be printing, or not connected to the print server.".into()
                } else {
                    format!("The print server says: {}", m.chars().take(200).collect::<String>())
                }
            }
            _ => f.say(&self.host),
        }
    }

    /// What this OctoPrint calls the card in the printer.
    fn card(&self) -> String {
        cached(&format!("{}|card", self.tag), 3600, || Ok(json!(if self.h.json("GET", "/api/files/printer", None).is_ok() { "printer" } else { "sdcard" }))).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "sdcard".into())
    }

    fn post(&self, path: &str, body: Value) -> Result<(), String> {
        self.h.json("POST", path, Some(&body)).map(|_| ()).map_err(|f| self.say(f))
    }

    /// What the printer is called in OctoPrint (the name of its printer profile), if it was given a name of its own.
    fn name(&self) -> Option<String> {
        let v = cached(&format!("{}|name", self.tag), 3600, || {
            let all = self.h.json("GET", "/api/printerprofiles", None).unwrap_or(Value::Null);
            let list: Vec<&Value> = all["profiles"].as_object().map(|m| m.values().collect()).unwrap_or_default();
            let cur = list.iter().find(|p| p["current"] == true).or_else(|| list.iter().find(|p| p["default"] == true)).or(list.first());
            Ok(json!(cur.and_then(|p| p["name"].as_str()).unwrap_or("")))
        });
        v.ok().and_then(|v| v.as_str().map(|s| s.trim().to_string())).filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("default"))
    }
}

impl Driver for Octo {
    fn status(&self) -> R {
        let job = match self.h.json("GET", "/api/job", None) {
            Ok(v) => v,
            Err(f) if f.status == 0 => return Ok(offline(&f.say(&self.host))),
            Err(f) if f.status == 401 || f.status == 403 => return Ok(locked(KEY_MSG)),
            Err(f) => return Err(self.say(f)),
        };
        // answers 409 while no printer is connected to OctoPrint: then there are no temperatures
        let pr = self.h.json("GET", "/api/printer?exclude=sd", None).unwrap_or(Value::Null);
        let num = |v: &Value| v.as_f64().unwrap_or(0.0);
        let (file, prog) = (&job["job"]["file"], &job["progress"]);
        let name = file["display"].as_str().or(file["name"].as_str()).unwrap_or("");
        let path = match file["path"].as_str() {
            Some(p) if !p.is_empty() => format!("{}/{}", file["origin"].as_str().unwrap_or("local"), p),
            _ => String::new(),
        };
        let completion = num(&prog["completion"]);
        let text = job["state"].as_str().unwrap_or("");
        let (state, state_text) = state_of(text, completion >= 100.0 && !path.is_empty());
        let msg = match state {
            "offline" => "The print server is running, but the printer is not connected to it. Connect it on the print server's own page.".to_string(),
            "error" => job["error"].as_str().map(String::from).unwrap_or_else(|| text.to_string()),
            _ => String::new(),
        };
        let t = &pr["temperature"];
        let tools: Vec<String> = t.as_object().map(|m| m.keys().filter(|k| k.starts_with("tool")).cloned().collect()).unwrap_or_default();
        let mut temps: Vec<Value> = Vec::new();
        for (i, k) in tools.iter().enumerate() {
            if t[k]["actual"].is_number() {
                temps.push(json!({"name": if tools.len() > 1 { format!("Nozzle {}", i + 1) } else { "Nozzle".into() }, "actual": num(&t[k]["actual"]), "target": num(&t[k]["target"])}));
            }
        }
        for (k, n) in [("bed", "Bed"), ("chamber", "Chamber")] {
            if t[k]["actual"].is_number() {
                temps.push(json!({"name": n, "actual": num(&t[k]["actual"]), "target": num(&t[k]["target"])}));
            }
        }
        let mut st = json!({
            "online": true, "state": state, "stateText": state_text, "msg": msg,
            "file": name, "path": path, "progress": if state == "finished" { 1.0 } else { (completion / 100.0).clamp(0.0, 1.0) },
            "elapsed": num(&prog["printTime"]) as u64, "left": num(&prog["printTimeLeft"]) as u64,
            "layer": 0, "layers": 0,
            "filePos": prog["filepos"].as_u64().unwrap_or(0), "fileSize": file["size"].as_u64().unwrap_or(0),
            "temps": temps, "caps": caps(),
        });
        if let Some(n) = self.name() {
            st["name"] = json!(n);
        }
        Ok(st)
    }

    fn files(&self, path: &str) -> R {
        let (origin, sub) = split(path)?;
        let url = if sub.is_empty() { format!("/api/files/{origin}") } else { format!("/api/files/{origin}/{}", enc(sub, false)) };
        let v = self.h.json("GET", &url, None).map_err(|f| self.say(f))?;
        let list = if sub.is_empty() { &v["files"] } else { &v["children"] };
        let (mut dirs, mut files): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
        for f in list.as_array().into_iter().flatten() {
            let p = f["path"].as_str().or(f["name"].as_str()).unwrap_or("");
            if p.is_empty() {
                continue;
            }
            let n = f["display"].as_str().or(f["name"].as_str()).unwrap_or(p);
            let kind = f["type"].as_str().unwrap_or("");
            let e = json!({"n": n, "d": kind == "folder", "s": f["size"].as_u64().unwrap_or(0), "t": f["date"].as_u64().unwrap_or(0), "p": format!("{origin}/{p}"), "k": kind == "machinecode"});
            if kind == "folder" {
                dirs.push(e);
            } else {
                files.push(e);
            }
        }
        dirs.sort_by_key(|d| d["n"].as_str().unwrap_or("").to_lowercase());
        files.sort_by_key(|f| std::cmp::Reverse(f["t"].as_u64().unwrap_or(0)));
        if origin == "local" && sub.is_empty() {
            // the card in the printer, if OctoPrint can see one
            let sd = self.h.json("GET", "/api/printer?exclude=temperature,state", None).ok().map_or(false, |p| p["sd"]["ready"].as_bool() == Some(true));
            if sd {
                dirs.push(json!({"n": "SD card in the printer", "d": true, "s": 0, "t": 0, "p": self.card(), "fixed": true}));
            }
        }
        dirs.extend(files);
        let here = if sub.is_empty() { origin.to_string() } else { format!("{origin}/{sub}") };
        let parent = match (origin, sub.is_empty()) {
            ("local", true) => Value::Null,
            (_, true) => json!(""),
            _ => parent_of(&here),
        };
        Ok(json!({"path": here, "parent": parent, "items": dirs, "free": v["free"], "total": v["total"], "readOnly": origin != "local"}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        let (origin, sub) = split(path)?;
        self.post(&format!("/api/files/{origin}/{}", enc(sub, false)), json!({"command": "select", "print": true}))
    }

    fn job(&self, what: &str) -> Result<(), String> {
        self.post(
            "/api/job",
            match what {
                "pause" => json!({"command": "pause", "action": "pause"}),
                "resume" => json!({"command": "pause", "action": "resume"}),
                _ => json!({"command": "cancel"}),
            },
        )
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let (origin, sub) = split(path)?;
        if sub.is_empty() {
            return Err("That cannot be deleted".into());
        }
        self.h.json("DELETE", &format!("/api/files/{origin}/{}", enc(sub, false)), None).map(|_| ()).map_err(|f| self.say(f))
    }

    fn upload(&self, file: &Path, name: &str, dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        let (origin, sub) = split(dir)?;
        if origin != "local" {
            return Err("Fleet cannot put files onto the card in the printer. Go back to the print server's own files first.".into());
        }
        let f = std::fs::File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let mut fields: Vec<(&str, &str)> = Vec::new();
        if !sub.is_empty() {
            fields.push(("path", sub));
        }
        if print {
            fields.push(("select", "true"));
            fields.push(("print", "true"));
        }
        let (ctype, total, body) = multipart(&fields, "file", name, Counting { inner: f, sent }, len);
        let v = http(&self.base, &self.key, 180).send("POST", "/api/files/local", &ctype, total, body, &[]).map_err(|f| self.say(f))?;
        let p = v["files"]["local"]["path"].as_str().map(String::from).unwrap_or_else(|| if sub.is_empty() { name.to_string() } else { format!("{sub}/{name}") });
        Ok(format!("local/{p}"))
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let (origin, sub) = split(path)?;
        if origin != "local" {
            return Err("Files on the card in the printer cannot be read back, so there is no model to draw. Print from the print server's own files to see it.".into());
        }
        let resp = http(&self.base, &self.key, 30).raw("GET", &format!("/downloads/files/local/{}", enc(sub, false)), None, &[]).map_err(|f| self.say(f))?;
        let len = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        let v = cached(&format!("{}|settings", self.tag), 60, || Ok(self.h.json("GET", "/api/settings", None).map(|s| s["webcam"].clone()).unwrap_or(Value::Null)))?;
        let mut urls: Vec<String> = Vec::new();
        let mut add = |u: &Value| {
            let u = cam::absolute(u.as_str().unwrap_or(""), &self.host);
            if !u.is_empty() && !urls.contains(&u) {
                urls.push(u);
            }
        };
        // the address meant for web pages first: the other one is often only valid on the printer's computer
        add(&v["streamUrl"]);
        for w in v["webcams"].as_array().into_iter().flatten() {
            add(&w["compat"]["stream"]);
            add(&w["compat"]["snapshot"]);
        }
        add(&v["snapshotUrl"]);
        add(&json!("/webcam/?action=snapshot"));
        Ok(cam::Src::Urls(urls))
    }
}

/// Getting a key without typing one: OctoPrint shows "Fleet wants access" on its page, and hands the
/// key over once that is allowed there.
pub fn auth(c: &Cfg, method: &str, p: &Value) -> R {
    if c.host.is_empty() {
        return Err("The printer has no address".into());
    }
    let o = Octo::new(&Cfg { key: String::new(), ..c.clone() });
    match method {
        "auth_begin" => {
            match o.h.raw("GET", "/plugin/appkeys/probe", None, &[]) {
                Ok(_) => {}
                Err(f) if f.status == 0 => return Err(f.say(&c.host)),
                Err(_) => return Ok(json!({"manual": true})),
            }
            let v = o.h.json("POST", "/plugin/appkeys/request", Some(&json!({"app": "Fleet"}))).map_err(|f| match f.status {
                429 => "The print server has been asked for a key too often just now. Wait a few minutes and try again, or paste a key from its settings (Application Keys).".to_string(),
                _ => f.say(&c.host),
            })?;
            match v["app_token"].as_str() {
                Some(t) if !t.is_empty() => Ok(json!({"token": t})),
                _ => Ok(json!({"manual": true})),
            }
        }
        _ => {
            let token = p["token"].as_str().unwrap_or("");
            if token.is_empty() || !token.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_') {
                return Err("That request is no longer known".into());
            }
            match o.h.raw("GET", &format!("/plugin/appkeys/request/{token}"), None, &[]) {
                Ok(r) if r.status() == 202 => Ok(json!({"state": "waiting"})),
                Ok(r) => {
                    let v: Value = serde_json::from_reader(r.into_reader().take(1 << 16)).unwrap_or(Value::Null);
                    match v["api_key"].as_str() {
                        Some(k) if !k.is_empty() => Ok(json!({"state": "ok", "key": k})),
                        _ => Ok(json!({"state": "waiting"})),
                    }
                }
                Err(f) if f.status == 404 => Ok(json!({"state": "denied"})),
                Err(f) => Err(f.say(&c.host)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states() {
        assert_eq!(state_of("Printing", false).0, "printing");
        assert_eq!(state_of("Printing from SD", false).0, "printing");
        assert_eq!(state_of("Pausing", false), ("paused", "Pausing".into()));
        assert_eq!(state_of("Operational", false).0, "idle");
        assert_eq!(state_of("Operational", true).0, "finished");
        assert_eq!(state_of("Offline (Error: SerialException)", false).0, "offline");
        assert_eq!(state_of("Error: Printer halted", false).0, "error");
        assert_eq!(state_of("Detecting serial connection", false).0, "busy");
        assert_eq!(state_of("Cancelling", false), ("printing", "Cancelling".into()));
    }

    #[test]
    fn paths() {
        assert_eq!(split("").unwrap(), ("local", ""));
        assert_eq!(split("local/a/b.gcode").unwrap(), ("local", "a/b.gcode"));
        assert_eq!(split("sdcard").unwrap(), ("sdcard", ""));
        assert_eq!(split("printer/a.gco").unwrap(), ("printer", "a.gco"));
        assert!(split("etc/passwd").is_err());
    }
}
