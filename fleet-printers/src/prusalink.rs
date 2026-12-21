//! Prusa printers, through PrusaLink (built into the MK4, MINI, XL and Core One; a Raspberry Pi on
//! older ones). Paths start with the storage: `usb/folder/FILE.GCO`.
use crate::{
    cache_get, cache_put, cached, cam,
    http::{enc, Counting, Fail, Http},
    locked, offline, parent_of, Cfg, Driver, R,
};
use serde_json::{json, Value};
use std::{io::Read, path::Path, sync::atomic::AtomicU64};

pub struct Prusa {
    h: Http,
    base: String,
    key: String,
    host: String,
    tag: String,
}

/// The printer shows a password under Settings, Network, PrusaLink. Newer firmware takes it as a key,
/// older firmware asks for the name "maker" with it. `name:password` chooses another name.
fn http(base: &str, key: &str, secs: u64) -> Http {
    let h = Http::new(base.to_string(), secs);
    if key.is_empty() {
        return h;
    }
    let (user, pass) = key.split_once(':').unwrap_or(("maker", key));
    h.with("X-Api-Key", pass).login(user, pass)
}

fn caps(camera: bool) -> Value {
    json!({"files": true, "upload": true, "control": true, "view": true, "delete": true, "camera": camera, "folders": false})
}

const KEY_MSG: &str = "The printer did not accept the password. It is shown on the printer's screen under Settings, Network, PrusaLink.";

impl Prusa {
    pub fn new(c: &Cfg) -> Prusa {
        let port = if c.port == 0 { 80 } else { c.port };
        let base = format!("http://{}:{port}", c.host);
        Prusa { h: http(&base, &c.key, 10), key: c.key.clone(), host: c.host.clone(), tag: format!("prusa|{}|{port}", c.host), base }
    }

    fn say(&self, f: Fail) -> String {
        match f.status {
            401 | 403 => KEY_MSG.into(),
            409 => "The printer is not ready for that right now. It may be printing, or that file is in use.".into(),
            _ => f.say(&self.host),
        }
    }

    /// The printer's storages that are there, by name: ("usb", the entry).
    fn storages(&self) -> Result<Vec<(String, Value)>, String> {
        let v = self.h.json("GET", "/api/v1/storage", None).map_err(|f| self.say(f))?;
        Ok(v["storage_list"].as_array().into_iter().flatten().filter(|s| s["available"].as_bool() != Some(false)).map(|s| (s["path"].as_str().unwrap_or("").trim_matches('/').to_string(), s.clone())).filter(|(n, _)| !n.is_empty()).collect())
    }

    fn job_id(&self) -> Result<u64, String> {
        let v = self.h.json("GET", "/api/v1/status", None).map_err(|f| self.say(f))?;
        v["job"]["id"].as_u64().ok_or_else(|| "Nothing is being printed right now.".to_string())
    }
}

impl Driver for Prusa {
    fn status(&self) -> R {
        let v = match self.h.json("GET", "/api/v1/status", None) {
            Ok(v) => v,
            Err(f) if f.status == 0 => return Ok(offline(&f.say(&self.host))),
            Err(f) if f.status == 401 || f.status == 403 => return Ok(locked(KEY_MSG)),
            Err(f) => return Err(self.say(f)),
        };
        let (p, j) = (&v["printer"], &v["job"]);
        let num = |v: &Value| v.as_f64().unwrap_or(0.0);
        let (state, text, msg) = match p["state"].as_str().unwrap_or("") {
            "PRINTING" => ("printing", "Printing", ""),
            "PAUSED" => ("paused", "Paused", ""),
            "FINISHED" => ("finished", "Finished", ""),
            "STOPPED" => ("cancelled", "Stopped", ""),
            "ERROR" => ("error", "Error", "The printer reports an error. Look at its screen."),
            "ATTENTION" => ("error", "Needs attention", "The printer is waiting for you. Look at its screen."),
            "BUSY" => ("busy", "Busy", ""),
            "READY" => ("idle", "Ready", ""),
            _ => ("idle", "Ready", ""),
        };
        // what is being printed does not change during a job: ask once per job
        let job = match j["id"].as_u64() {
            Some(id) => cached(&format!("{}|job|{id}", self.tag), 600, || self.h.json("GET", "/api/v1/job", None).map_err(|f| f.text).and_then(|v| if v["file"].is_object() { Ok(v) } else { Err(String::new()) })).unwrap_or(Value::Null),
            None => Value::Null,
        };
        let f = &job["file"];
        let short = f["name"].as_str().unwrap_or("");
        let path = if short.is_empty() { String::new() } else { format!("{}/{short}", f["path"].as_str().unwrap_or("").trim_matches('/')).trim_start_matches('/').to_string() };
        if let Some(dl) = f["refs"]["download"].as_str().filter(|d| d.starts_with('/')) {
            cache_put(&format!("{}|dl|{path}", self.tag), json!(dl));
        }
        let mut temps = Vec::new();
        for (k, kt, n) in [("temp_nozzle", "target_nozzle", "Nozzle"), ("temp_bed", "target_bed", "Bed")] {
            if p[k].is_number() {
                temps.push(json!({"name": n, "actual": num(&p[k]), "target": num(&p[kt])}));
            }
        }
        Ok(json!({
            "online": true, "state": state, "stateText": text, "msg": msg,
            "file": f["display_name"].as_str().unwrap_or(short), "path": path,
            "progress": if state == "finished" { 1.0 } else { (num(&j["progress"]) / 100.0).clamp(0.0, 1.0) },
            "elapsed": num(&j["time_printing"]) as u64, "left": num(&j["time_remaining"]) as u64,
            "layer": 0, "layers": 0, "filePos": 0, "fileSize": f["size"].as_u64().unwrap_or(0),
            "temps": temps, "caps": caps(v["camera"].is_object()),
        }))
    }

    fn files(&self, path: &str) -> R {
        let stores = self.storages()?;
        let mut p = path.trim_matches('/').to_string();
        if p.is_empty() && stores.len() == 1 {
            p = stores[0].0.clone();
        }
        if p.is_empty() {
            let items: Vec<Value> = stores.iter().map(|(n, s)| json!({"n": s["name"].as_str().filter(|x| !x.is_empty()).unwrap_or(n), "d": true, "s": 0, "t": 0, "p": n, "fixed": true})).collect();
            return Ok(json!({"path": "", "parent": null, "items": items}));
        }
        let v = self.h.json("GET", &format!("/api/v1/files/{}", enc(&p, false)), None).map_err(|f| self.say(f))?;
        let (mut dirs, mut files): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
        for c in v["children"].as_array().into_iter().flatten() {
            let short = c["name"].as_str().unwrap_or("");
            if short.is_empty() {
                continue;
            }
            let kind = c["type"].as_str().unwrap_or("");
            if let Some(dl) = c["refs"]["download"].as_str().filter(|d| d.starts_with('/')) {
                cache_put(&format!("{}|dl|{p}/{short}", self.tag), json!(dl));
            }
            let e = json!({"n": c["display_name"].as_str().unwrap_or(short), "d": kind == "FOLDER", "s": c["size"].as_u64().unwrap_or(0), "t": c["m_timestamp"].as_u64().unwrap_or(0), "p": format!("{p}/{short}"), "k": kind == "PRINT_FILE"});
            if kind == "FOLDER" {
                dirs.push(e);
            } else {
                files.push(e);
            }
        }
        dirs.sort_by_key(|d| d["n"].as_str().unwrap_or("").to_lowercase());
        files.sort_by_key(|f| std::cmp::Reverse(f["t"].as_u64().unwrap_or(0)));
        dirs.extend(files);
        let store = stores.iter().find(|(n, _)| Some(n.as_str()) == p.split('/').next()).map(|(_, s)| s.clone()).unwrap_or(Value::Null);
        let parent = match p.contains('/') {
            true => parent_of(&p),
            false if stores.len() > 1 => json!(""),
            false => Value::Null,
        };
        Ok(json!({"path": p, "parent": parent, "items": dirs, "free": store["free_space"], "total": store["total_space"], "readOnly": store["read_only"].as_bool() == Some(true)}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        self.h.json("POST", &format!("/api/v1/files/{}", enc(path.trim_matches('/'), false)), None).map(|_| ()).map_err(|f| self.say(f))
    }

    fn job(&self, what: &str) -> Result<(), String> {
        let id = self.job_id()?;
        let r = match what {
            "pause" => self.h.json("PUT", &format!("/api/v1/job/{id}/pause"), None),
            "resume" => self.h.json("PUT", &format!("/api/v1/job/{id}/resume"), None),
            _ => self.h.json("DELETE", &format!("/api/v1/job/{id}"), None),
        };
        r.map(|_| ()).map_err(|f| self.say(f))
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let p = path.trim_matches('/');
        if !p.contains('/') {
            return Err("That cannot be deleted".into());
        }
        self.h.raw("DELETE", &format!("/api/v1/files/{}", enc(p, false)), None, &[("Force", "?1")]).map(|_| ()).map_err(|f| self.say(f))
    }

    fn upload(&self, file: &Path, name: &str, dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        let mut dir = dir.trim_matches('/').to_string();
        if dir.is_empty() {
            let stores = self.storages()?;
            dir = stores.iter().find(|(_, s)| s["read_only"].as_bool() != Some(true)).or(stores.first()).map(|(n, _)| n.clone()).ok_or("The printer has no storage to put the file on. Plug a USB drive into it.")?;
        }
        let f = std::fs::File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let path = format!("{dir}/{name}");
        let h = http(&self.base, &self.key, 180);
        // have the sign-in settled before the file goes, not after
        h.prime("/api/version");
        h.send("PUT", &format!("/api/v1/files/{}", enc(&path, false)), "application/octet-stream", len, Counting { inner: f, sent }, &[("Print-After-Upload", if print { "?1" } else { "?0" }), ("Overwrite", "?1")]).map_err(|f| self.say(f))?;
        Ok(path)
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let p = path.trim_matches('/');
        // where the printer serves this file from: it says so itself (in the folder's list, in the job, or when asked
        // about the file); only a printer that does not say gets the path itself tried
        let known = cache_get(&format!("{}|dl|{p}", self.tag), 86_400).and_then(|v| v.as_str().map(String::from));
        let asked = || self.h.json("GET", &format!("/api/v1/files/{}", enc(p, false)), None).ok().and_then(|v| v["refs"]["download"].as_str().filter(|d| d.starts_with('/')).map(String::from));
        let url = known.or_else(asked).unwrap_or_else(|| format!("/{}", enc(p, false)));
        let resp = http(&self.base, &self.key, 30).raw("GET", &url, None, &[]).map_err(|f| self.say(f))?;
        let len = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        let none = "This printer has no camera that Fleet can reach. Add a camera address or a USB camera in the printer's settings in Fleet.";
        match self.h.raw("GET", "/api/v1/cameras/snap", None, &[]) {
            Ok(r) if r.status() == 200 => {
                let mut b = Vec::new();
                r.into_reader().take(16 << 20).read_to_end(&mut b).map_err(|_| "The camera's picture did not arrive completely.".to_string())?;
                Ok(cam::Src::Bytes(b))
            }
            Ok(_) => Err(none.into()),
            Err(f) if f.status == 0 || f.status == 401 || f.status == 403 => Err(self.say(f)),
            Err(_) => Err(none.into()),
        }
    }
}
