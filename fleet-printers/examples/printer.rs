//! Talks to a printer from the command line, the same way the app does. For trying things out:
//!
//!   cargo run --example printer -- '{"printer":"moonraker","host":"192.168.1.50"}' status
//!   cargo run --example printer -- '{}' discover
//!   cargo run --example printer -- '{"printer":"octoprint","host":"10.0.0.5","printerKey":"..."}' files '{"path":""}'
//!   cargo run --example printer -- '{...}' send benchy.gcode          (uploads a file; add "print" to start it)
//!   cargo run --example printer -- '{...}' picture out.jpg '{"file":"benchy.gcode","progress":0.4}'
//!   cargo run --example printer -- '{...}' camera out.jpg
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{io::Read, time::Duration};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("usage: printer '<printer as JSON>' <request> [parameters as JSON | file]");
        std::process::exit(2);
    }
    let cfg: Value = serde_json::from_str(&a[0]).expect("the printer must be JSON");
    let call = |m: &str, p: Value| fleet_printers::call(&cfg, m, &p);
    let fail = |e: String| -> ! {
        eprintln!("error: {e}");
        std::process::exit(1)
    };
    match a[1].as_str() {
        "send" => {
            let path = a.get(2).expect("which file?");
            let mut data = Vec::new();
            std::fs::File::open(path).and_then(|mut f| f.read_to_end(&mut data)).expect("cannot read the file");
            let name = std::path::Path::new(path).file_name().unwrap().to_string_lossy().to_string();
            let t = call("put_begin", json!({"name": name, "size": data.len()})).unwrap_or_else(|e| fail(e));
            let token = t["token"].as_str().unwrap().to_string();
            for c in data.chunks(700_000) {
                call("put_chunk", json!({"token": token, "data": B64.encode(c)})).unwrap_or_else(|e| fail(e));
            }
            call("put_end", json!({"token": token, "print": a.get(3).map_or(false, |x| x == "print"), "dir": a.get(4).cloned().unwrap_or_default()})).unwrap_or_else(|e| fail(e));
            loop {
                let s = call("put_state", json!({"token": token})).unwrap_or_else(|e| fail(e));
                eprintln!("{} {}/{}", s["phase"].as_str().unwrap_or(""), s["sent"], s["size"]);
                match s["phase"].as_str() {
                    Some("done") => return println!("{s}"),
                    Some("error") => fail(s["error"].as_str().unwrap_or("").to_string()),
                    _ => std::thread::sleep(Duration::from_millis(200)),
                }
            }
        }
        "picture" | "camera" => {
            let out = a.get(2).expect("where to write the picture?");
            let p: Value = a.get(3).map(|s| serde_json::from_str(s).expect("parameters must be JSON")).unwrap_or(json!({}));
            let method = if a[1] == "camera" { "snap" } else { "view" };
            for _ in 0..600 {
                let v = call(method, p.clone()).unwrap_or_else(|e| fail(e));
                if let Some(d) = v["data"].as_str() {
                    std::fs::write(out, B64.decode(d).unwrap()).expect("cannot write the picture");
                    let mut rest = v.clone();
                    rest["data"] = json!(format!("{} bytes", d.len() * 3 / 4));
                    return println!("{rest}");
                }
                if v["state"] != "loading" {
                    return println!("{v}");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            fail("the model took too long to load".into());
        }
        m => {
            let p: Value = a.get(2).map(|s| serde_json::from_str(s).expect("parameters must be JSON")).unwrap_or(json!({}));
            match call(m, p) {
                Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
                Err(e) => fail(e),
            }
        }
    }
}
