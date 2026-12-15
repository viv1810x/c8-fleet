//! Test: opens a forwarded connection to the machine's SSH port through the agent and prints the SSH banner.
//!   cargo run --example ssh_banner -- 127.0.0.1 22
use fleet_proto::{connect, key_from_string, Msg, PORT};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let host = a.first().cloned().unwrap_or("127.0.0.1".into());
    let port: u64 = a.get(1).and_then(|p| p.parse().ok()).unwrap_or(22);
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".config"));
    let key = key_from_string(&std::fs::read_to_string(base.join("fleet-agent/key")).unwrap()).unwrap();
    let (mut tx, mut rx) = connect((host.as_str(), PORT), &key, Duration::from_secs(5)).await.expect("connect");
    tx.send(&Msg::Req { id: 1, method: "tcp.open".into(), params: serde_json::json!({ "port": port }) }).await.unwrap();
    let mut ch = 0;
    loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Ok(Msg::Res { result: Ok(v), .. })) => {
                ch = v["ch"].as_u64().unwrap() as u32;
                println!("opened channel {ch}");
            }
            Ok(Ok(Msg::Res { result: Err(e), .. })) => return println!("error: {e}"),
            Ok(Ok(Msg::Data { data, .. })) => {
                print!("banner: {}", String::from_utf8_lossy(&data));
                // say hello back, then close; the server should answer with its key exchange
                tx.send(&Msg::Data { ch, data: b"SSH-2.0-FleetTest\r\n".to_vec() }).await.unwrap();
                if let Ok(Ok(Msg::Data { data, .. })) = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
                    println!("server replied with {} bytes (key exchange)", data.len());
                }
                tx.send(&Msg::Close { ch }).await.unwrap();
                return;
            }
            other => return println!("stopped: {other:?}"),
        }
    }
}
