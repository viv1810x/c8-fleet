//! Sending a file to a printer. The file first arrives here in pieces (from the phone or computer
//! that picked it), then goes to the printer in the background while its progress can be asked for.
use crate::{dir, driver, rand_hex, Cfg, R};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

struct Stage {
    path: PathBuf,
    name: String,
    size: u64,
    got: u64,
    phase: &'static str,
    sent: Arc<AtomicU64>,
    error: String,
    result: String,
    at: Instant,
}

static STAGES: Mutex<Option<HashMap<String, Stage>>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut HashMap<String, Stage>) -> T) -> T {
    f(STAGES.lock().unwrap().get_or_insert_with(HashMap::new))
}

/// A file name that is only a name: no folders, nothing a printer's firmware could trip over.
pub fn clean_name(n: &str) -> String {
    let base = n.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = base.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>' | '|' | '?' | '*' | ':')).collect();
    s.trim().trim_start_matches('.').chars().take(180).collect()
}

/// Removes pieces of uploads that were given up on.
fn sweep() {
    with(|m| {
        m.retain(|_, s| {
            let keep = s.at.elapsed() < Duration::from_secs(6 * 3600);
            if !keep {
                let _ = std::fs::remove_file(&s.path);
            }
            keep
        })
    });
    if let Ok(rd) = std::fs::read_dir(dir()) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).map_or(false, |d| d > Duration::from_secs(12 * 3600));
            if old && e.file_name().to_string_lossy().starts_with("up-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

pub fn stage(method: &str, p: &Value) -> R {
    let token = p["token"].as_str().unwrap_or("").to_string();
    match method {
        "put_begin" => {
            let name = clean_name(p["name"].as_str().unwrap_or(""));
            let size = p["size"].as_u64().unwrap_or(0);
            if name.is_empty() {
                return Err("The file has no name".into());
            }
            if size == 0 {
                return Err("The file is empty".into());
            }
            if size > 4 << 30 {
                return Err("The file is too large to send (over 4 GB)".into());
            }
            sweep();
            let token = rand_hex(12);
            let path = dir().join(format!("up-{token}"));
            std::fs::File::create(&path).map_err(|e| format!("Could not make room for the file: {e}"))?;
            with(|m| m.insert(token.clone(), Stage { path, name: name.clone(), size, got: 0, phase: "staging", sent: Arc::new(AtomicU64::new(0)), error: String::new(), result: String::new(), at: Instant::now() }));
            Ok(json!({"token": token, "name": name}))
        }
        "put_chunk" => {
            let data = B64.decode(p["data"].as_str().unwrap_or("")).map_err(|_| "A piece of the file arrived damaged".to_string())?;
            with(|m| {
                let s = m.get_mut(&token).ok_or("That upload is no longer known")?;
                if s.phase != "staging" || s.got + data.len() as u64 > s.size {
                    return Err("More arrived than the file is long".to_string());
                }
                let mut f = std::fs::OpenOptions::new().append(true).open(&s.path).map_err(|e| e.to_string())?;
                f.write_all(&data).map_err(|e| format!("Could not keep the file: {e}"))?;
                s.got += data.len() as u64;
                s.at = Instant::now();
                Ok(json!({"got": s.got}))
            })
        }
        "put_state" => with(|m| {
            let s = m.get(&token).ok_or("That upload is no longer known")?;
            let out = json!({"phase": s.phase, "got": s.got, "size": s.size, "sent": s.sent.load(Ordering::Relaxed).min(s.size), "error": s.error, "path": s.result, "name": s.name});
            if matches!(s.phase, "done" | "error") {
                let s = m.remove(&token).unwrap();
                let _ = std::fs::remove_file(&s.path);
            }
            Ok(out)
        }),
        "put_abort" => with(|m| {
            // one that is already on its way to the printer finishes; its outcome is then dropped
            if matches!(m.get(&token), Some(s) if s.phase == "staging") {
                let s = m.remove(&token).unwrap();
                let _ = std::fs::remove_file(&s.path);
            }
            Ok(json!({"ok": true}))
        }),
        _ => Err("unknown".into()),
    }
}

/// `{token, print, dir}`: the whole file is here; send it on to the printer. Answers at once,
/// `put_state` tells how it is going.
pub fn finish(c: &Cfg, p: &Value) -> R {
    let token = p["token"].as_str().unwrap_or("").to_string();
    let (print, folder) = (p["print"].as_bool() == Some(true), p["dir"].as_str().unwrap_or("").trim_matches('/').to_string());
    let (path, name, sent) = with(|m| {
        let s = m.get_mut(&token).ok_or("That upload is no longer known")?;
        if s.phase != "staging" {
            return Err("That upload is already on its way".to_string());
        }
        if s.got != s.size {
            return Err(format!("The file did not arrive completely ({} of {} bytes). Try again.", s.got, s.size));
        }
        s.phase = "sending";
        Ok((s.path.clone(), s.name.clone(), s.sent.clone()))
    })?;
    let d = driver(c)?;
    let c = c.clone();
    std::thread::spawn(move || {
        let res = d.upload(&path, &name, &folder, print, &sent);
        if let Ok(on_printer) = &res {
            crate::view::forget(&c, on_printer);
            if c.kind == "sdcp" {
                crate::sdcp::remember(&c, on_printer, &path);
            }
        }
        with(|m| {
            if let Some(s) = m.get_mut(&token) {
                match res {
                    Ok(on_printer) => {
                        s.phase = "done";
                        s.result = on_printer;
                    }
                    Err(e) => {
                        s.phase = "error";
                        s.error = e;
                    }
                }
                s.at = Instant::now();
            }
        });
    });
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_only_names() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\Users\\me\\benchy (1).gcode"), "benchy (1).gcode");
        assert_eq!(clean_name("  .hidden.gcode "), "hidden.gcode");
        assert_eq!(clean_name("a\"b<c>.gcode\n"), "abc.gcode");
        assert_eq!(clean_name("/"), "");
    }

    #[test]
    fn a_file_arrives_in_pieces() {
        crate::set_dir(std::env::temp_dir().join(format!("fleet-printers-test-{}", rand_hex(4))));
        let t = stage("put_begin", &json!({"name": "x/y.gcode", "size": 5})).unwrap();
        assert_eq!(t["name"], "y.gcode");
        let tok = t["token"].as_str().unwrap();
        assert_eq!(stage("put_chunk", &json!({"token": tok, "data": B64.encode(b"G1 ")})).unwrap()["got"], 3);
        assert!(finish(&Cfg { kind: "moonraker".into(), host: "127.0.0.1".into(), ..Default::default() }, &json!({"token": tok})).unwrap_err().contains("did not arrive completely"));
        assert_eq!(stage("put_chunk", &json!({"token": tok, "data": B64.encode(b"X1")})).unwrap()["got"], 5);
        assert!(stage("put_chunk", &json!({"token": tok, "data": B64.encode(b"!")})).is_err(), "more than announced is refused");
        let st = stage("put_state", &json!({"token": tok})).unwrap();
        assert_eq!((st["phase"].as_str(), st["got"].as_u64()), (Some("staging"), Some(5)));
        assert_eq!(std::fs::read(dir().join(format!("up-{tok}"))).unwrap(), b"G1 X1");
        stage("put_abort", &json!({"token": tok})).unwrap();
        assert!(!dir().join(format!("up-{tok}")).exists());
        assert!(stage("put_state", &json!({"token": tok})).is_err());
        let _ = std::fs::remove_dir_all(dir());
    }
}
