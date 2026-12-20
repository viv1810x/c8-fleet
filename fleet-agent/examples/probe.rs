// Test client: `cargo run --example probe -- <host> <method> [json params]...`
// or `probe <host> @requests.txt`, a file with one `method [json params]` per line.
// Each answer is printed as `method: ok <json>` or `method: ERR <message>`.
// FLEET_KEY=... gives the pairing key (default: this machine's own agent key).
// FLEET_SAVE_FRAME=file.jpg keeps the newest screen picture received.
// FLEET_FULL=1 prints long answers whole (they are cut at 1500 characters otherwise).
// FLEET_ACK=1 confirms every picture received, as the app does (start the screen with "ack":true).
// A line starting with `!` is sent without waiting for its answer, as the app sends mouse and keys.
use fleet_proto::{connect, key_from_string, Msg, PORT};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let host = a.first().cloned().unwrap_or("127.0.0.1".into());
    let base = if cfg!(windows) {
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap())
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".config"))
    };
    let key = key_from_string(&std::env::var("FLEET_KEY").unwrap_or_else(|_| std::fs::read_to_string(base.join("fleet-agent").join("key")).unwrap())).unwrap();
    let save = std::env::var_os("FLEET_SAVE_FRAME");
    let ack = std::env::var_os("FLEET_ACK").is_some();
    let began = std::time::Instant::now();

    // the requests: (method, params)
    let mut reqs: Vec<(String, serde_json::Value)> = vec![];
    let mut i = 1;
    while i < a.len() {
        if let Some(file) = a[i].strip_prefix('@') {
            for line in std::fs::read_to_string(file).expect("requests file").lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                let (m, p) = line.split_once(' ').unwrap_or((line, ""));
                reqs.push((m.to_string(), if p.trim().is_empty() { serde_json::Value::Null } else { serde_json::from_str(p.trim()).expect("bad json in requests file") }));
            }
            i += 1;
            continue;
        }
        let params: serde_json::Value = a.get(i + 1).filter(|s| s.starts_with('{')).map(|s| serde_json::from_str(s).unwrap()).unwrap_or(serde_json::Value::Null);
        reqs.push((a[i].clone(), params.clone()));
        i += if params.is_null() { 1 } else { 2 };
    }

    let (mut tx, mut rx) = connect((host.as_str(), PORT), &key, Duration::from_secs(5)).await.expect("connect");
    let mut id = 1;
    for (method, params) in reqs {
        if method == "sleep" {
            // not a request: keep reading (pictures arrive) for this many milliseconds
            let until = tokio::time::Instant::now() + Duration::from_millis(params["ms"].as_u64().unwrap_or(500));
            while let Ok(m) = tokio::time::timeout_at(until, rx.recv()).await {
                if let Ok(Msg::Frame { mon, w, h, jpeg }) = m {
                    println!("frame monitor {mon} {w}x{h} {} bytes at {} ms", jpeg.len(), began.elapsed().as_millis());
                    if let Some(f) = &save {
                        let _ = std::fs::write(f, &jpeg);
                    }
                    if ack {
                        tx.send(&Msg::Req { id: 0, method: "screen.ack".into(), params: serde_json::Value::Null }).await.unwrap();
                    }
                }
            }
            continue;
        }
        if let Some(m) = method.strip_prefix('!') {
            tx.send(&Msg::Req { id: 0, method: m.to_string(), params }).await.unwrap();
            continue;
        }
        tx.send(&Msg::Req { id, method: method.clone(), params }).await.unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("timeout").expect("recv") {
                Msg::Res { id: rid, result } if rid == id => {
                    let s = match result {
                        Ok(v) => format!("ok {v}"),
                        Err(e) => format!("ERR {e}"),
                    };
                    let cut = if std::env::var_os("FLEET_FULL").is_some() { s.len() } else { s.char_indices().nth(1500).map(|(i, _)| i).unwrap_or(s.len()) };
                    println!("{method}: {}{}", &s[..cut], if cut < s.len() { "…" } else { "" });
                    break;
                }
                Msg::Frame { mon, w, h, jpeg } => {
                    println!("frame monitor {mon} {w}x{h} {} bytes at {} ms", jpeg.len(), began.elapsed().as_millis());
                    if let Some(f) = &save {
                        let _ = std::fs::write(f, &jpeg);
                    }
                    if ack {
                        tx.send(&Msg::Req { id: 0, method: "screen.ack".into(), params: serde_json::Value::Null }).await.unwrap();
                    }
                }
                _ => {}
            }
        }
        id += 1;
    }
}
