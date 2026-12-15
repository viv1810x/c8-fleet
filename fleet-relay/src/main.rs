//! Fleet relay: the server program that lets Fleet apps reach their machines from anywhere, with nothing to set up
//! on the users' side. It has no UI. Run it on your server and put it behind a Cloudflare Tunnel for HTTPS and a
//! domain (this program can run the tunnel for you, see `fleet-relay tunnel`).
//!
//!   fleet-relay run [--listen 127.0.0.1:47900]   start the relay
//!   fleet-relay install-service                  install and start it as a systemd user service
//!   fleet-relay uninstall-service
//!   fleet-relay tunnel set <hostname> <token>    expose it through a Cloudflare Tunnel (status | off | install-cloudflared)
//!
//! How it works: a Fleet Agent keeps a control WebSocket open at `/a/<id>`. When an app connects to `/c/<id>`, the
//! relay gives it a session id and tells the agent, the agent opens `/a/<id>/<session>`, and the relay pipes the two
//! sockets together. `<id>` is a hash of the machine's pairing key. App and agent run an end-to-end encrypted
//! handshake over the pipe, so this program only ever sees ciphertext and stores nothing. Same protocol as
//! `relay-worker/` (the Cloudflare Worker version), so users can be moved between them without a new release.
mod tunnel;

use futures_util::{SinkExt, StreamExt};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        protocol::{frame::coding::CloseCode, CloseFrame, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

type Ws = WebSocketStream<TcpStream>;

const MAX_MESSAGE: usize = 4 * 1024 * 1024;
const MAX_AGENTS: usize = 20_000;
const MAX_SESSIONS_PER_AGENT: usize = 16;
const CONTROL_IDLE: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    ctl: HashMap<String, (u64, mpsc::UnboundedSender<String>)>,
    waiting: HashMap<String, oneshot::Sender<Ws>>,
    sessions: HashMap<String, usize>,
}

struct Shared {
    st: Mutex<State>,
    next: AtomicU64,
    live_sessions: AtomicUsize,
}

fn hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn short(id: &str) -> &str {
    &id[..8.min(id.len())]
}

fn reply(code: u16, body: &str) -> ErrorResponse {
    tokio_tungstenite::tungstenite::http::Response::builder().status(code).body(Some(body.to_string())).unwrap()
}

fn home() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn systemctl(args: &[&str]) -> bool {
    std::process::Command::new("systemctl").arg("--user").args(args).status().map(|s| s.success()).unwrap_or(false)
}

fn unit_path() -> std::path::PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home().join(".config")).join("systemd/user/fleet-relay.service")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("run") => {
            let listen = args.iter().position(|a| a == "--listen").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| "127.0.0.1:47900".into());
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
            if let Err(e) = rt.block_on(serve(listen)) {
                eprintln!("fleet-relay: {e}");
                std::process::exit(1);
            }
        }
        Some("install-service") => {
            let exe = std::env::current_exe().expect("cannot find myself");
            let p = unit_path();
            std::fs::create_dir_all(p.parent().unwrap()).expect("cannot create the systemd folder");
            let unit = format!("[Unit]\nDescription=Fleet relay\nAfter=network-online.target\n\n[Service]\nExecStart={} run\nRestart=always\nRestartSec=3\nLimitNOFILE=65536\n\n[Install]\nWantedBy=default.target\n", exe.display());
            std::fs::write(&p, unit).expect("cannot write the service file");
            let ok = systemctl(&["daemon-reload"]) && systemctl(&["enable", "--now", "fleet-relay"]);
            let _ = std::process::Command::new("loginctl").arg("enable-linger").status();
            if ok {
                println!("Fleet relay is running on 127.0.0.1:47900.\nNext: expose it with a Cloudflare Tunnel:  fleet-relay tunnel set <hostname> <token>\nCheck it:        curl http://127.0.0.1:47900/health");
            } else {
                eprintln!("Could not start it with systemd. Run `fleet-relay run` instead.");
                std::process::exit(1);
            }
        }
        Some("uninstall-service") => {
            systemctl(&["disable", "--now", "fleet-relay"]);
            let _ = std::fs::remove_file(unit_path());
            systemctl(&["daemon-reload"]);
            println!("Fleet relay removed.");
        }
        Some("tunnel") => tunnel::cli(&args[1..]),
        Some("--version") | Some("-V") => println!("fleet-relay {}", env!("CARGO_PKG_VERSION")),
        _ => println!("Fleet relay\n  fleet-relay run [--listen 127.0.0.1:47900]\n  fleet-relay install-service | uninstall-service\n  fleet-relay tunnel set <hostname> <token> | status | off | install-cloudflared\n  fleet-relay --version"),
    }
}

async fn serve(listen: String) -> std::io::Result<()> {
    let l = TcpListener::bind(&listen).await?;
    eprintln!("fleet-relay {} listening on {listen}", env!("CARGO_PKG_VERSION"));
    let sh = Arc::new(Shared { st: Mutex::new(State::default()), next: AtomicU64::new(1), live_sessions: AtomicUsize::new(0) });
    tokio::spawn(tunnel::supervise());
    loop {
        let (mut sock, _) = l.accept().await?;
        let sh = sh.clone();
        tokio::spawn(async move {
            let _ = sock.set_nodelay(true);
            // Plain HTTP (health checks from Cloudflare, curl, monitors) is answered here; WebSockets continue below.
            let mut head = [0u8; 2048];
            let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(10), sock.peek(&mut head)).await else { return };
            let text = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
            if !text.contains("upgrade: websocket") {
                use tokio::io::AsyncWriteExt;
                let path = text.split_whitespace().nth(1).unwrap_or("");
                let (code, body) = if path == "/" || path == "/health" {
                    let g = sh.st.lock().unwrap();
                    ("200 OK", format!("{{\"ok\":true,\"agents\":{},\"sessions\":{}}}\n", g.ctl.len(), sh.live_sessions.load(Ordering::Relaxed)))
                } else {
                    ("404 Not Found", "Not found\n".to_string())
                };
                let _ = sock.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                let _ = sock.shutdown().await;
                return;
            }
            let mut path = String::new();
            let p = &mut path;
            let sh2 = sh.clone();
            let cfg = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
            let hs = accept_hdr_async_with_config(
                sock,
                move |req: &Request, resp: Response| {
                    let path = req.uri().path();
                    if path == "/" || path == "/health" {
                        let (a, s) = {
                            let g = sh2.st.lock().unwrap();
                            (g.ctl.len(), sh2.live_sessions.load(Ordering::Relaxed))
                        };
                        return Err(reply(200, &format!("{{\"ok\":true,\"agents\":{a},\"sessions\":{s}}}\n")));
                    }
                    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
                    let ok = match parts.as_slice() {
                        ["a", id] | ["c", id] => hex(id, 32),
                        ["a", id, sid] => hex(id, 32) && hex(sid, 16),
                        _ => false,
                    };
                    if !ok {
                        return Err(reply(404, "Not found\n"));
                    }
                    *p = path.to_string();
                    Ok(resp)
                },
                Some(cfg),
            );
            let Ok(Ok(ws)) = tokio::time::timeout(Duration::from_secs(10), hs).await else { return };
            let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
            match parts.as_slice() {
                ["a", id] => control(ws, id.to_string(), sh).await,
                ["c", id] => client(ws, id.to_string(), sh).await,
                ["a", id, sid] => {
                    let w = sh.st.lock().unwrap().waiting.remove(&format!("{id}/{sid}"));
                    if let Some(w) = w {
                        let _ = w.send(ws);
                    }
                }
                _ => {}
            }
        });
    }
}

async fn control(ws: Ws, id: String, sh: Arc<Shared>) {
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let me = sh.next.fetch_add(1, Ordering::Relaxed);
    {
        let mut g = sh.st.lock().unwrap();
        if g.ctl.len() >= MAX_AGENTS && !g.ctl.contains_key(&id) {
            return;
        }
        g.ctl.insert(id.clone(), (me, tx)); // replaces (and so closes) an older connection for the same machine
    }
    eprintln!("agent {} online", short(&id));
    loop {
        tokio::select! {
            Some(m) = rx.recv() => { if sink.send(Message::text(m)).await.is_err() { break; } }
            m = tokio::time::timeout(CONTROL_IDLE, stream.next()) => match m {
                Ok(Some(Ok(Message::Text(t)))) if t.as_str() == "ping" => { if sink.send(Message::text("pong")).await.is_err() { break; } }
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
                _ => {}
            },
            else => break,
        }
    }
    let mut g = sh.st.lock().unwrap();
    if g.ctl.get(&id).map(|c| c.0) == Some(me) {
        g.ctl.remove(&id);
        eprintln!("agent {} offline", short(&id));
    }
}

async fn client(mut ws: Ws, id: String, sh: Arc<Shared>) {
    let sid = format!("{:016x}", sh.next.fetch_add(1, Ordering::Relaxed) ^ (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0).rotate_left(17)));
    let key = format!("{id}/{sid}");
    let (tx, rx) = oneshot::channel();
    let ctl = {
        let mut g = sh.st.lock().unwrap();
        let busy = g.sessions.get(&id).copied().unwrap_or(0) >= MAX_SESSIONS_PER_AGENT;
        let c = g.ctl.get(&id).map(|c| c.1.clone()).filter(|_| !busy);
        if c.is_some() {
            g.waiting.insert(key.clone(), tx);
            *g.sessions.entry(id.clone()).or_default() += 1;
        }
        c
    };
    let Some(ctl) = ctl else {
        let _ = ws.close(Some(CloseFrame { code: CloseCode::Again, reason: "That machine is offline".into() })).await;
        return;
    };
    let _ = ctl.send(format!("{{\"s\":\"{sid}\"}}"));
    let agent = tokio::time::timeout(Duration::from_secs(15), rx).await;
    let leave = |sh: &Shared| {
        let mut g = sh.st.lock().unwrap();
        g.waiting.remove(&key);
        if let Some(n) = g.sessions.get_mut(&id) {
            *n -= 1;
            if *n == 0 {
                g.sessions.remove(&id);
            }
        }
    };
    let Ok(Ok(agent)) = agent else {
        leave(&sh);
        let _ = ws.close(Some(CloseFrame { code: CloseCode::Again, reason: "The machine did not answer".into() })).await;
        return;
    };
    sh.live_sessions.fetch_add(1, Ordering::Relaxed);
    let (mut cs, mut cr) = ws.split();
    let (mut as_, mut ar) = agent.split();
    let up = async {
        while let Some(Ok(m)) = cr.next().await {
            if m.is_close() || as_.send(m).await.is_err() {
                break;
            }
        }
    };
    let down = async {
        while let Some(Ok(m)) = ar.next().await {
            if m.is_close() || cs.send(m).await.is_err() {
                break;
            }
        }
    };
    tokio::select! { _ = up => {}, _ = down => {} }
    sh.live_sessions.fetch_sub(1, Ordering::Relaxed);
    leave(&sh);
}
