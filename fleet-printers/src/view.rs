//! The picture of the model being printed. The G-code is fetched from the printer once (in the
//! background), read into layers and kept; each request then only draws.
use crate::{driver, gcode, is_gcode, render, Cfg, R};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

enum State {
    Loading { read: Arc<AtomicU64>, total: Arc<AtomicU64> },
    Ready(Arc<gcode::Model>, Arc<Mutex<Option<render::Cache>>>),
    Failed(String),
}

struct Slot {
    state: State,
    used: Instant,
}

static MODELS: Mutex<Option<HashMap<String, Slot>>> = Mutex::new(None);

fn key(c: &Cfg, file: &str) -> String {
    format!("{}|{}|{}", c.kind, c.host, file)
}

fn with<T>(f: impl FnOnce(&mut HashMap<String, Slot>) -> T) -> T {
    f(MODELS.lock().unwrap().get_or_insert_with(HashMap::new))
}

/// A model that has been read already, if this file's has.
fn ready(c: &Cfg, file: &str) -> Option<Arc<gcode::Model>> {
    with(|m| match m.get(&key(c, file)).map(|s| &s.state) {
        Some(State::Ready(model, _)) => Some(model.clone()),
        _ => None,
    })
}

fn load(c: Cfg, file: String, read: Arc<AtomicU64>, total: Arc<AtomicU64>) {
    std::thread::spawn(move || {
        let res = driver(&c).and_then(|d| d.gcode(&file)).and_then(|(src, size)| {
            total.store(size, Ordering::Relaxed);
            gcode::parse(src, &|n| read.store(n, Ordering::Relaxed))
        });
        with(|m| {
            // room for a few models only: the one read longest ago goes
            while m.values().filter(|s| matches!(s.state, State::Ready(..))).count() >= 3 {
                let oldest = m.iter().filter(|(_, s)| matches!(s.state, State::Ready(..))).min_by_key(|(_, s)| s.used).map(|(k, _)| k.clone());
                match oldest {
                    Some(k) => m.remove(&k),
                    None => break,
                };
            }
            let state = match res {
                Ok(model) => State::Ready(Arc::new(model), Arc::new(Mutex::new(None))),
                Err(e) => State::Failed(e),
            };
            m.insert(key(&c, &file), Slot { state, used: Instant::now() });
        });
    });
}

/// Which layer is being printed and how far through it, from whatever the printer reports.
fn place(m: &gcode::Model, p: &Value) -> (usize, f32) {
    let n = m.layers.len();
    if p["whole"].as_bool() == Some(true) {
        return (n, 0.0);
    }
    if let Some(at) = p["at"].as_u64() {
        return ((at as usize).saturating_add(1).min(n), 0.0);
    }
    let pos = p["pos"].as_u64().unwrap_or(0);
    if pos > 0 {
        return m.at_pos(pos);
    }
    let layer = p["layer"].as_u64().unwrap_or(0) as usize;
    if layer > 0 {
        return ((layer - 1).min(n.saturating_sub(1)), 1.0);
    }
    let pr = p["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    if pr >= 1.0 {
        return (n, 0.0);
    }
    let (a, b) = m.span();
    m.at_pos(a + ((b - a) as f64 * pr) as u64)
}

/// `{file, pos | layer | progress | at | whole, w, h, top, color}` to `{state: "ready", data, layer, layers, z}`,
/// `{state: "loading", pct}` while the file is being fetched, or `{state: "none", why}`.
pub fn get(c: &Cfg, p: &Value) -> R {
    let file = p["file"].as_str().unwrap_or("").to_string();
    if file.is_empty() {
        return Ok(json!({"state": "none", "why": "Nothing is being printed."}));
    }
    // (Bambu Lab printers print zipped files with the G-code inside, and name the job rather than the file)
    let zipped = c.kind == "bambu" && (file.starts_with("job|") || file.to_ascii_lowercase().ends_with(".3mf"));
    if !is_gcode(&file) && !zipped {
        let low = file.to_ascii_lowercase();
        let why = if low.ends_with(".bgcode") || low.ends_with(".bgc") {
            "This file is binary G-code, which Fleet cannot draw yet."
        } else if c.kind == "sdcp" {
            "Resin printers print whole pictures of each layer, so there are no lines to draw. The layer count above shows how far it is."
        } else {
            "Fleet can draw G-code files only."
        };
        return Ok(json!({"state": "none", "why": why}));
    }
    let k = key(c, &file);
    let found = with(|m| {
        // a file that could not be fetched is tried again after a while, or at once when asked to
        let stale = matches!(m.get(&k), Some(s) if matches!(s.state, State::Failed(_)) && (p["retry"].as_bool() == Some(true) || s.used.elapsed().as_secs() > 20));
        if stale {
            m.remove(&k);
        }
        match m.get_mut(&k) {
            Some(s) => Some(match &s.state {
                State::Loading { read, total } => Err(json!({"state": "loading", "pct": match total.load(Ordering::Relaxed) { 0 => 0, t => (read.load(Ordering::Relaxed) * 100 / t).min(99) }})),
                State::Failed(e) => Err(json!({"state": "none", "why": e})),
                State::Ready(model, cache) => {
                    s.used = Instant::now();
                    Ok((model.clone(), cache.clone()))
                }
            }),
            None => {
                let (read, total) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
                m.insert(k.clone(), Slot { state: State::Loading { read: read.clone(), total: total.clone() }, used: Instant::now() });
                load(c.clone(), file.clone(), read, total);
                None
            }
        }
    });
    let (model, cache) = match found {
        None => return Ok(json!({"state": "loading", "pct": 0})),
        Some(Err(v)) => return Ok(v),
        Some(Ok(x)) => x,
    };
    let (layer, frac) = place(&model, p);
    let n = model.layers.len();
    let size = |k: &str| p[k].as_u64().unwrap_or(640).clamp(160, 1280) as usize;
    let color = p["color"].as_array().filter(|a| a.len() == 3).map(|a| [a[0].as_u64().unwrap_or(80) as u8, a[1].as_u64().unwrap_or(140) as u8, a[2].as_u64().unwrap_or(255) as u8]).unwrap_or([80, 140, 255]);
    // from where: straight down, or turned, tilted, brought closer and moved as the app asks (the usual view if it does not)
    let num = |k: &str, usual: f32| p[k].as_f64().map(|v| v as f32).unwrap_or(usual);
    let cam = render::Cam { top: p["top"].as_bool() == Some(true), turn: num("turn", 45.0), tilt: num("tilt", 30.0), zoom: num("zoom", 1.0), dx: num("dx", 0.0), dy: num("dy", 0.0), ball: p["orbit"].as_bool() == Some(true) };
    let jpeg = render::jpeg(&model, layer, frac, size("w"), size("h"), cam, color, &mut cache.lock().unwrap())?;
    let shown = layer.min(n.saturating_sub(1));
    Ok(json!({"state": "ready", "mime": "image/jpeg", "data": B64.encode(jpeg), "layer": (layer + 1).min(n), "layers": n, "z": model.layers[shown].z, "height": model.top, "simplified": model.simplified}))
}

/// Printers that do not say which layer they are on get it from the model, once that has been read.
pub fn fill_layers(c: &Cfg, st: &mut Value) {
    if st["layers"].as_u64().unwrap_or(0) > 0 {
        return;
    }
    let file = st["path"].as_str().unwrap_or("").to_string();
    if file.is_empty() || !matches!(st["state"].as_str(), Some("printing" | "paused")) {
        return;
    }
    if let Some(m) = ready(c, &file) {
        let (layer, _) = place(&m, &json!({"pos": st["filePos"], "progress": st["progress"]}));
        st["layer"] = json!((layer + 1).min(m.layers.len()));
        st["layers"] = json!(m.layers.len());
    }
}

/// Forgets a file's model (after the file was replaced by an upload with the same name).
pub fn forget(c: &Cfg, file: &str) {
    with(|m| m.remove(&key(c, file)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_layer_from_what_the_printer_says() {
        let mut s = String::from("M83\n");
        for i in 0..10 {
            s.push_str(&format!("G1 Z{:.1}\nG1 X0 Y0\nG1 X10 E1\nG1 Y10 E1\n", 0.2 * (i + 1) as f32));
        }
        let m = gcode::parse(s.as_bytes(), &|_| {}).unwrap();
        assert_eq!(m.layers.len(), 10);
        assert_eq!(place(&m, &json!({"whole": true})), (10, 0.0));
        assert_eq!(place(&m, &json!({"at": 3})), (4, 0.0));
        assert_eq!(place(&m, &json!({"layer": 4})), (3, 1.0));
        assert_eq!(place(&m, &json!({"layer": 99})), (9, 1.0));
        assert_eq!(place(&m, &json!({"pos": m.layers[6].start + 1})).0, 6);
        assert_eq!(place(&m, &json!({"progress": 0.0})), (0, 0.0));
        assert_eq!(place(&m, &json!({"progress": 0.55})).0, 5);
        assert_eq!(place(&m, &json!({"progress": 1.0})), (10, 0.0));
    }
}
