//! Klipper printers, through Moonraker (the service Mainsail and Fluidd talk to).
use crate::{
    base_name, cached, cam,
    http::{enc, multipart, Counting, Fail, Http},
    is_gcode, locked, offline, parent_of, Cfg, Driver, R,
};
use serde_json::{json, Value};
use std::{io::Read, path::Path, sync::atomic::AtomicU64};

pub struct Moon {
    h: Http,
    base: String,
    key: String,
    host: String,
    tag: String,
}

/// Moonraker wraps its answers: `{"result": ...}`.
fn res(v: Value) -> Value {
    match v {
        Value::Object(mut m) if m.contains_key("result") => m.remove("result").unwrap(),
        v => v,
    }
}

fn http(base: &str, key: &str, secs: u64) -> Http {
    let h = Http::new(base.to_string(), secs);
    if key.is_empty() {
        h
    } else {
        h.with("X-Api-Key", key)
    }
}

/// "heater_generic chamber_heater" to "Chamber heater".
fn heater_name(obj: &str, nozzles: usize) -> String {
    if obj == "heater_bed" {
        return "Bed".into();
    }
    if let Some(n) = obj.strip_prefix("extruder") {
        return match (nozzles, n.parse::<usize>().unwrap_or(0)) {
            (0 | 1, _) => "Nozzle".into(),
            (_, i) => format!("Nozzle {}", i + 1),
        };
    }
    let n = obj.split_once(' ').map_or(obj, |x| x.1).replace('_', " ");
    let mut c = n.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

const KEY_MSG: &str = "This printer asks for an API key. You find it in Mainsail or Fluidd under Settings, or in the file moonraker.conf.";

impl Moon {
    pub fn new(c: &Cfg) -> Moon {
        let port = if c.port == 0 { 7125 } else { c.port };
        let base = format!("http://{}:{port}", c.host);
        Moon { h: http(&base, &c.key, 10), key: c.key.clone(), host: c.host.clone(), tag: format!("moon|{}|{port}", c.host), base }
    }

    fn get(&self, path: &str) -> Result<Value, Fail> {
        self.h.json("GET", path, None).map(res)
    }

    /// Moonraker says what is wrong in `{"error": {"message": ...}}`; that is better than a number.
    fn say(&self, f: Fail) -> String {
        // (403 is not about keys here: Moonraker answers it when a file is in use)
        if f.status >= 400 && f.status != 401 {
            if let Some(m) = serde_json::from_str::<Value>(&f.text).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)) {
                let m: String = m.lines().next().unwrap_or("").chars().take(200).collect();
                if !m.trim().is_empty() {
                    return format!("The printer says: {}", m.trim());
                }
            }
        }
        match f.status {
            401 => KEY_MSG.into(),
            403 => "The printer does not allow that right now.".into(),
            _ => f.say(&self.host),
        }
    }

    fn post(&self, path: &str) -> Result<(), String> {
        self.h.json("POST", path, None).map(|_| ()).map_err(|f| self.say(f))
    }

    /// The printer's heaters and the chamber's thermometer, by Klipper's names.
    /// The heaters and chamber sensors this printer has. `Err` (with the words for it) only when the
    /// printer cannot be reached at all, so that nobody waits for a second request to fail as well.
    fn heaters(&self) -> Result<Vec<String>, String> {
        let mut down = None;
        let v = cached(&format!("{}|objects", self.tag), 300, || {
            let all = self.get("/printer/objects/list").map_err(|f| {
                if f.status == 0 {
                    down = Some(f.say(&self.host));
                }
                f.text
            })?;
            let mut keep: Vec<String> = Vec::new();
            for o in all["objects"].as_array().into_iter().flatten().filter_map(|o| o.as_str()) {
                let nozzle = o.starts_with("extruder") && o[8..].chars().all(|c| c.is_ascii_digit());
                let chamber = (o.starts_with("temperature_sensor ") || o.starts_with("temperature_fan ")) && o.to_ascii_lowercase().contains("chamber");
                if nozzle || o == "heater_bed" || o.starts_with("heater_generic ") || chamber {
                    keep.push(o.to_string());
                }
            }
            // nozzles first, then the bed, then the rest
            keep.sort_by_key(|o| (if o.starts_with("extruder") { 0 } else if o == "heater_bed" { 1 } else { 2 }, o.clone()));
            keep.truncate(8);
            Ok(json!(keep))
        });
        if let Some(m) = down {
            return Err(m);
        }
        Ok(match v {
            Ok(v) => v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect(),
            Err(_) => vec!["extruder".into(), "heater_bed".into()],
        })
    }

    /// What the slicer wrote into the file: how long it should take.
    fn estimate(&self, file: &str) -> f64 {
        cached(&format!("{}|meta|{file}", self.tag), 900, || self.get(&format!("/server/files/metadata?filename={}", enc(file, true))).map_err(|f| f.text)).ok().and_then(|m| m["estimated_time"].as_f64()).unwrap_or(0.0)
    }
}

#[allow(non_snake_case)]
fn CAPS() -> Value {
    json!({"files": true, "upload": true, "control": true, "view": true, "delete": true, "camera": true, "folders": true})
}

impl Driver for Moon {
    fn status(&self) -> R {
        let heaters = match self.heaters() {
            Ok(h) => h,
            Err(m) => return Ok(offline(&m)),
        };
        let mut q = String::from("/printer/objects/query?webhooks&print_stats&virtual_sdcard&display_status");
        for o in &heaters {
            q.push('&');
            q.push_str(&enc(o, true));
        }
        let v = match self.get(&q) {
            Ok(v) => v,
            Err(f) if f.status == 0 => return Ok(offline(&f.say(&self.host))),
            Err(f) if f.status == 401 => return Ok(locked(KEY_MSG)),
            Err(f) => {
                // Moonraker is there, Klipper is not answering it
                return match self.get("/server/info") {
                    Ok(i) => {
                        let k = i["klippy_state"].as_str().unwrap_or("disconnected");
                        Ok(json!({"online": true, "state": "error", "stateText": "Klipper is not running", "msg": format!("The printer's computer answers, but Klipper (the part that drives the printer) is {k}. Restart it from the printer's own page."), "temps": [], "caps": CAPS()}))
                    }
                    Err(g) if g.status == 0 => Ok(offline(&g.say(&self.host))),
                    Err(_) => Err(self.say(f)),
                };
            }
        };
        let s = &v["status"];
        let (ps, sd, wh) = (&s["print_stats"], &s["virtual_sdcard"], &s["webhooks"]);
        let num = |v: &Value| v.as_f64().unwrap_or(0.0);
        let path = ps["filename"].as_str().unwrap_or("").to_string();
        let klippy = wh["state"].as_str().unwrap_or("ready");
        let (state, text, msg) = if klippy != "ready" {
            ("error", if klippy == "startup" { "Starting up" } else { "Klipper has stopped" }, wh["state_message"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string())
        } else {
            match ps["state"].as_str().unwrap_or("standby") {
                "printing" => ("printing", "Printing", String::new()),
                "paused" => ("paused", "Paused", String::new()),
                "complete" => ("finished", "Finished", String::new()),
                "cancelled" => ("cancelled", "Cancelled", String::new()),
                "error" => ("error", "Error", ps["message"].as_str().unwrap_or("").to_string()),
                _ => ("idle", "Ready", String::new()),
            }
        };
        let active = matches!(state, "printing" | "paused");
        let by_file = num(&sd["progress"]);
        let shown = match s["display_status"]["progress"].as_f64() {
            Some(p) if p > 0.0 => p,
            _ => by_file,
        };
        let progress = if state == "finished" { 1.0 } else { shown.clamp(0.0, 1.0) };
        let elapsed = num(&ps["print_duration"]);
        let left = if active && elapsed > 0.0 {
            let slicer = Some(self.estimate(&path)).filter(|e| *e > 0.0).map(|e| (e - elapsed).max(0.0));
            let file = Some(by_file).filter(|p| *p > 0.01).map(|p| elapsed / p - elapsed);
            match (slicer, file) {
                (Some(a), Some(b)) => (a + b) / 2.0,
                (a, b) => a.or(b).unwrap_or(0.0),
            }
        } else {
            0.0
        };
        let nozzles = heaters.iter().filter(|h| h.starts_with("extruder")).count();
        let temps: Vec<Value> = heaters.iter().filter(|h| s[h.as_str()]["temperature"].is_number()).map(|h| json!({"name": heater_name(h, nozzles), "actual": num(&s[h.as_str()]["temperature"]), "target": num(&s[h.as_str()]["target"])})).collect();
        Ok(json!({
            "online": true, "state": state, "stateText": text, "msg": msg,
            "file": base_name(&path), "path": path, "progress": progress,
            "elapsed": elapsed as u64, "left": left as u64,
            "layer": ps["info"]["current_layer"].as_u64().unwrap_or(0), "layers": ps["info"]["total_layer"].as_u64().unwrap_or(0),
            "filePos": sd["file_position"].as_u64().unwrap_or(0), "fileSize": sd["file_size"].as_u64().unwrap_or(0),
            "temps": temps, "caps": CAPS(),
        }))
    }

    fn files(&self, path: &str) -> R {
        let p = path.trim_matches('/');
        let full = if p.is_empty() { "gcodes".to_string() } else { format!("gcodes/{p}") };
        let v = self.get(&format!("/server/files/directory?path={}&extended=false", enc(&full, true))).map_err(|f| self.say(f))?;
        let join = |n: &str| if p.is_empty() { n.to_string() } else { format!("{p}/{n}") };
        let when = |v: &Value| v.as_f64().unwrap_or(0.0) as u64;
        let mut dirs: Vec<Value> = Vec::new();
        for d in v["dirs"].as_array().into_iter().flatten() {
            let n = d["dirname"].as_str().unwrap_or("");
            if !n.is_empty() && !n.starts_with('.') {
                dirs.push(json!({"n": n, "d": true, "s": 0, "t": when(&d["modified"]), "p": join(n)}));
            }
        }
        let mut files: Vec<Value> = Vec::new();
        for f in v["files"].as_array().into_iter().flatten() {
            let n = f["filename"].as_str().unwrap_or("");
            if !n.is_empty() && !n.starts_with('.') {
                files.push(json!({"n": n, "d": false, "s": f["size"].as_u64().unwrap_or(0), "t": when(&f["modified"]), "p": join(n), "k": is_gcode(n)}));
            }
        }
        dirs.sort_by_key(|d| d["n"].as_str().unwrap_or("").to_lowercase());
        files.sort_by_key(|f| std::cmp::Reverse(f["t"].as_u64().unwrap_or(0)));
        dirs.extend(files);
        Ok(json!({"path": p, "parent": parent_of(p), "items": dirs, "free": v["disk_usage"]["free"], "total": v["disk_usage"]["total"]}))
    }

    fn start(&self, path: &str) -> Result<(), String> {
        self.post(&format!("/printer/print/start?filename={}", enc(path.trim_start_matches('/'), true)))
    }

    fn job(&self, what: &str) -> Result<(), String> {
        self.post(&format!("/printer/print/{what}"))
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let p = path.trim_start_matches('/');
        let url = match p.strip_suffix('/') {
            Some(dir) => format!("/server/files/directory?path={}&force=true", enc(&format!("gcodes/{dir}"), true)),
            None => format!("/server/files/gcodes/{}", enc(p, false)),
        };
        self.h.json("DELETE", &url, None).map(|_| ()).map_err(|f| self.say(f))
    }

    fn upload(&self, file: &Path, name: &str, dir: &str, print: bool, sent: &AtomicU64) -> Result<String, String> {
        let f = std::fs::File::open(file).map_err(|e| format!("The file could not be read: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let dir = dir.trim_matches('/');
        let mut fields = vec![("root", "gcodes")];
        if !dir.is_empty() {
            fields.push(("path", dir));
        }
        if print {
            fields.push(("print", "true"));
        }
        let (ctype, total, body) = multipart(&fields, "file", name, Counting { inner: f, sent }, len);
        // the printer's small computer may take a while to file a large upload away
        let v = http(&self.base, &self.key, 180).send("POST", "/server/files/upload", &ctype, total, body, &[]).map(res).map_err(|f| self.say(f))?;
        Ok(v["item"]["path"].as_str().map(String::from).unwrap_or_else(|| if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }))
    }

    fn gcode(&self, path: &str) -> Result<(Box<dyn Read + Send>, u64), String> {
        let resp = http(&self.base, &self.key, 30).raw("GET", &format!("/server/files/gcodes/{}", enc(path.trim_start_matches('/'), false)), None, &[]).map_err(|f| self.say(f))?;
        let len = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok((Box::new(resp.into_reader()), len))
    }

    fn camera(&self) -> Result<cam::Src, String> {
        let v = cached(&format!("{}|cams", self.tag), 60, || Ok(self.get("/server/webcams/list").unwrap_or(Value::Null)))?;
        let mut urls: Vec<String> = Vec::new();
        for w in v["webcams"].as_array().into_iter().flatten().filter(|w| w["enabled"].as_bool() != Some(false)) {
            for k in ["snapshot_url", "stream_url"] {
                let u = cam::absolute(w[k].as_str().unwrap_or(""), &self.host);
                if !u.is_empty() && !urls.contains(&u) {
                    urls.push(u);
                }
            }
        }
        // where the camera is by custom, for printers that do not list one
        let usual = format!("http://{}/webcam/?action=snapshot", self.host);
        if !urls.contains(&usual) {
            urls.push(usual);
        }
        Ok(cam::Src::Urls(urls))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heater_names() {
        assert_eq!(heater_name("extruder", 1), "Nozzle");
        assert_eq!(heater_name("extruder", 2), "Nozzle 1");
        assert_eq!(heater_name("extruder1", 2), "Nozzle 2");
        assert_eq!(heater_name("heater_bed", 1), "Bed");
        assert_eq!(heater_name("heater_generic chamber_heater", 1), "Chamber heater");
        assert_eq!(heater_name("temperature_sensor chamber", 1), "Chamber");
    }

    #[test]
    fn unwraps_answers() {
        assert_eq!(res(json!({"result": {"a": 1}})), json!({"a": 1}));
        assert_eq!(res(json!({"item": {"path": "x"}})), json!({"item": {"path": "x"}}));
    }
}
