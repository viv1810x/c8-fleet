// Test client: `cargo run --example probe -- <host> <method> [json params]...`
use fleet_proto::{connect, key_from_string, Msg, PORT};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let host = a.first().cloned().unwrap_or("127.0.0.1".into());
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".config"));
    let key = key_from_string(&std::env::var("FLEET_KEY").unwrap_or_else(|_| std::fs::read_to_string(base.join("fleet-agent/key")).unwrap())).unwrap();
    let (mut tx, mut rx) = if let Some(u) = host.strip_prefix("relay+") {
        fleet_proto::connect_relay(u, &key, Duration::from_secs(15)).await.expect("connect")
    } else if host.starts_with("ws://") || host.starts_with("wss://") {
        fleet_proto::connect_ws(&host, &key, Duration::from_secs(8)).await.expect("connect")
    } else {
        connect((host.as_str(), PORT), &key, Duration::from_secs(5)).await.expect("connect")
    };
    let mut id = 1;
    let mut i = 1;
    while i < a.len() {
        let method = a[i].clone();
        let params: serde_json::Value = a.get(i + 1).filter(|s| s.starts_with('{')).map(|s| serde_json::from_str(s).unwrap()).unwrap_or(serde_json::Value::Null);
        i += if params.is_null() { 1 } else { 2 };
        tx.send(&Msg::Req { id, method: method.clone(), params }).await.unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("timeout").expect("recv") {
                Msg::Res { id: rid, result } if rid == id => {
                    let s = format!("{:?}", result);
                    println!("{method}: {}", if s.len() > 700 { format!("{}…", &s[..700]) } else { s });
                    break;
                }
                Msg::Frame { mon, w, h, jpeg } => println!("frame monitor {mon} {w}x{h} {} bytes", jpeg.len()),
                _ => {}
            }
        }
        id += 1;
    }
}
