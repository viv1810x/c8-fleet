//! Fleet in a browser. Serves the same screens as the app and answers the app's commands over one WebSocket,
//! talking to your computers through Fleet Agent (home network or Tailscale) just like the app does.
//! Everything is behind a password. Run it on an always-on machine and open it from a phone or any computer.
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use blake2::{Blake2s256, Digest};
use fleet_proto::{connect, key_from_string, Msg, Sender, PORT};
use futures_util::{SinkExt, StreamExt};
use russh::client::{self, Handler};
use russh::keys::{self, ssh_key, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::ChannelMsg;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    net::UdpSocket,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{broadcast, mpsc, oneshot, Mutex as AMutex},
};

const LOGIN: &str = include_str!("login.html");
const LOGIN_JS: &str = include_str!("login.js");

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
struct Device {
    id: String,
    name: String,
    host: String,
    kind: String,
    group: String,
    ssh: bool,
    ssh_port: u16,
    user: String,
    pass: String,
    key: String,
    host_key: String,
    ctrl_url: String,
    mac: String,
    status_port: u16,
    agent_port: u16,
    agent_key: String,
    ts_host: String,
    // a 3D printer (group "printer"): which kind, where its interface is, its key, where its camera is
    printer: String,
    printer_port: u16,
    printer_key: String,
    printer_id: String,
    cam: String,
    cam_via: String,
    via: String,
}

type Reply = Result<Value, String>;

struct Conn {
    tx: AMutex<Sender>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Reply>>>,
    next: AtomicU32,
    dead: AtomicBool,
    route: &'static str,
    chans: Mutex<ChanState>,
}

#[derive(Default)]
struct ChanState {
    map: HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>,
    early: HashMap<u32, Vec<Vec<u8>>>,
}

enum Cmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

struct App {
    dir: PathBuf,
    www: PathBuf,
    lock: Mutex<()>,
    conns: Mutex<HashMap<String, Arc<Conn>>>,
    gates: Mutex<HashMap<String, Arc<AMutex<()>>>>,
    /// machine id -> (browser connection, its channel number for pictures, outgoing messages of that browser)
    sinks: Mutex<HashMap<String, (u64, u32, mpsc::UnboundedSender<Message>)>>,
    ssh: Mutex<HashMap<String, mpsc::UnboundedSender<Cmd>>>,
    ev: broadcast::Sender<String>,
    tokens: Mutex<HashSet<String>>,
    /// wrong passwords in a row, and until when logging in is refused
    fails: Mutex<(u32, Option<std::time::Instant>)>,
    next_ws: AtomicU64,
}

impl App {
    fn read(&self) -> Vec<Device> {
        std::fs::read_to_string(self.dir.join("devices.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn write(&self, list: &[Device]) -> Result<(), String> {
        let p = self.dir.join("devices.json");
        let tmp = self.dir.join("devices.json.tmp");
        std::fs::write(&tmp, serde_json::to_string(list).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }
    fn emit(&self, name: &str, payload: Value) {
        let _ = self.ev.send(json!({ "ev": name, "p": payload }).to_string());
    }
}

// ---------- the agent link (same logic as the app) ----------

fn local_v4() -> Option<std::net::Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v) => Some(v),
        _ => None,
    }
}

fn same_network(host: &str) -> bool {
    let (Some(me), Ok(them)) = (local_v4(), host.parse::<std::net::Ipv4Addr>()) else { return false };
    if !them.is_private() || !me.is_private() {
        return false;
    }
    let (a, b) = (me.octets(), them.octets());
    a[0] == b[0] && a[1] == b[1] && (a[2] == b[2] || a[0] == 10)
}

async fn conn_for(app: &Arc<App>, id: &str) -> Result<Arc<Conn>, String> {
    if let Some(c) = app.conns.lock().unwrap().get(id) {
        if !c.dead.load(Ordering::Relaxed) {
            return Ok(c.clone());
        }
    }
    let gate = app.gates.lock().unwrap().entry(id.to_string()).or_default().clone();
    let _turn = gate.lock().await;
    if let Some(c) = app.conns.lock().unwrap().get(id) {
        if !c.dead.load(Ordering::Relaxed) {
            return Ok(c.clone());
        }
    }
    let dev = app.read().into_iter().find(|d| d.id == id).ok_or("Unknown machine")?;
    let key = key_from_string(&dev.agent_key).ok_or("This machine is not paired with Fleet Agent yet. Scan its QR code (run fleet-qr on it).")?;
    let port = if dev.agent_port == 0 { PORT } else { dev.agent_port };
    // Straight to the machine first; if that fails and it has a Tailscale address, that one. Nothing in between.
    let ts = Some(dev.ts_host.trim().to_string()).filter(|t| !t.is_empty() && *t != dev.host.trim());
    let at_home = same_network(dev.host.trim());
    let lan = connect((dev.host.trim(), port), &key, Duration::from_millis(if at_home { 8000 } else if ts.is_some() { 2500 } else { 6000 })).await;
    let (tx, mut rx, route) = match (lan, ts) {
        (Ok((t, r)), _) => (t, r, "lan"),
        (Err(e), Some(t)) if !e.to_string().contains("pairing key") => match connect((t.as_str(), port), &key, Duration::from_secs(5)).await {
            Ok((tx, rx)) => (tx, rx, "tailscale"),
            Err(e2) if e2.to_string().contains("pairing key") => return Err(format!("AGENT:{e2}")),
            Err(e2) => return Err(format!("AGENT:Could not reach it directly ({e}) or over Tailscale ({e2}). Is Tailscale on, on this server and on that machine?")),
        },
        (Err(e), _) => return Err(format!("AGENT:{e}")),
    };
    let c = Arc::new(Conn { tx: AMutex::new(tx), pending: Mutex::new(HashMap::new()), next: AtomicU32::new(1), dead: AtomicBool::new(false), route, chans: Mutex::new(ChanState::default()) });
    let c2 = c.clone();
    let (app2, id2) = (app.clone(), id.to_string());
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(Msg::Res { id, result }) => {
                    if let Some(s) = c2.pending.lock().unwrap().remove(&id) {
                        let _ = s.send(result);
                    }
                }
                Ok(Msg::Frame { mon, w, h, jpeg }) => {
                    let sinks = app2.sinks.lock().unwrap();
                    if let Some((_, ch, out)) = sinks.get(&id2) {
                        let mut b = Vec::with_capacity(9 + jpeg.len());
                        b.extend_from_slice(&ch.to_be_bytes());
                        b.push(mon);
                        b.extend_from_slice(&w.to_be_bytes());
                        b.extend_from_slice(&h.to_be_bytes());
                        b.extend_from_slice(&jpeg);
                        let _ = out.send(Message::Binary(b.into()));
                    }
                }
                Ok(Msg::Event { name, data }) => app2.emit("agent-event", json!({"id": id2, "name": name, "data": data})),
                Ok(Msg::Data { ch, data }) => {
                    let mut g = c2.chans.lock().unwrap();
                    match g.map.get(&ch) {
                        Some(t) => {
                            let _ = t.send(data);
                        }
                        None => {
                            let e = g.early.entry(ch).or_default();
                            if e.len() < 64 {
                                e.push(data);
                            }
                        }
                    }
                }
                Ok(Msg::Close { ch }) => {
                    let mut g = c2.chans.lock().unwrap();
                    g.map.remove(&ch);
                    g.early.remove(&ch);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        c2.dead.store(true, Ordering::Relaxed);
        c2.chans.lock().unwrap().map.clear();
        for (_, s) in c2.pending.lock().unwrap().drain() {
            let _ = s.send(Err("AGENT:The connection to the machine was lost".into()));
        }
        app2.emit("agent-closed", json!({"id": id2}));
    });
    app.conns.lock().unwrap().insert(id.to_string(), c.clone());
    Ok(c)
}

async fn once(c: &Arc<Conn>, method: &str, params: Value, wait: Duration) -> Reply {
    let id = c.next.fetch_add(1, Ordering::Relaxed);
    let (s, r) = oneshot::channel();
    c.pending.lock().unwrap().insert(id, s);
    if c.tx.lock().await.send(&Msg::Req { id, method: method.to_string(), params }).await.is_err() {
        c.dead.store(true, Ordering::Relaxed);
        c.pending.lock().unwrap().remove(&id);
        return Err("AGENT:The connection to the machine was lost".into());
    }
    match tokio::time::timeout(wait, r).await {
        Ok(Ok(v)) => v,
        Ok(Err(_)) => Err("AGENT:The connection to the machine was lost".into()),
        Err(_) => {
            c.pending.lock().unwrap().remove(&id);
            Err("AGENT:The machine did not answer in time".into())
        }
    }
}

async fn agent_call(app: &Arc<App>, id: &str, method: &str, params: Value) -> Reply {
    let wait = Duration::from_secs(if method == "screen.start" { 130 } else { 30 });
    let c = conn_for(app, id).await?;
    match once(&c, method, params.clone(), wait).await {
        Err(e) if e.starts_with("AGENT:The connection") => {
            let c = conn_for(app, id).await?;
            once(&c, method, params, wait).await
        }
        r => r,
    }
}

async fn open_stream(app: &Arc<App>, id: &str, port: u16) -> Result<tokio::io::DuplexStream, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let c = conn_for(app, id).await?;
    let res = once(&c, "tcp.open", json!({ "port": port }), Duration::from_secs(15)).await?;
    let ch = res["ch"].as_u64().ok_or("The machine did not open the connection")? as u32;
    let (rtx, mut rrx) = mpsc::unbounded_channel::<Vec<u8>>();
    {
        let mut g = c.chans.lock().unwrap();
        for d in g.early.remove(&ch).unwrap_or_default() {
            let _ = rtx.send(d);
        }
        g.map.insert(ch, rtx);
    }
    let (near, far) = tokio::io::duplex(256 * 1024);
    let (mut far_r, mut far_w) = tokio::io::split(far);
    let c_in = c.clone();
    tokio::spawn(async move {
        while let Some(d) = rrx.recv().await {
            if far_w.write_all(&d).await.is_err() {
                break;
            }
        }
        let _ = far_w.shutdown().await;
    });
    tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match far_r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if c_in.tx.lock().await.send(&Msg::Data { ch, data: buf[..n].to_vec() }).await.is_err() {
                        return;
                    }
                }
            }
        }
        c_in.chans.lock().unwrap().map.remove(&ch);
        let _ = c_in.tx.lock().await.send(&Msg::Close { ch }).await;
    });
    Ok(near)
}

// ---------- terminal (SSH) ----------

struct Client {
    known: String,
    seen: Arc<Mutex<String>>,
    mismatch: Arc<Mutex<bool>>,
}

impl Handler for Client {
    type Error = russh::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let fp = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.fingerprint(ssh_key::HashAlg::Sha256).to_string(),
            PublicKeyOrCertificate::Certificate(c) => c.public_key().fingerprint(ssh_key::HashAlg::Sha256).to_string(),
        };
        *self.seen.lock().unwrap() = fp.clone();
        if self.known.is_empty() || self.known == fp {
            Ok(true)
        } else {
            *self.mismatch.lock().unwrap() = true;
            Ok(false)
        }
    }
}

fn ssh_emit(app: &App, sid: &str, kind: &str, data: String) {
    app.emit(&format!("ssh-{sid}"), json!({ "kind": kind, "data": data }));
}

async fn run_ssh(app: Arc<App>, sid: String, dev: Device, cols: u32, rows: u32, mut rx: mpsc::UnboundedReceiver<Cmd>) -> Result<(), String> {
    let seen = Arc::new(Mutex::new(String::new()));
    let mismatch = Arc::new(Mutex::new(false));
    let handler = Client { known: dev.host_key.clone(), seen: seen.clone(), mismatch: mismatch.clone() };
    let config = Arc::new(client::Config { inactivity_timeout: None, keepalive_interval: Some(Duration::from_secs(20)), ..Default::default() });
    let port = if dev.ssh_port == 0 { 22 } else { dev.ssh_port };
    let has_agent = !dev.agent_key.is_empty();
    let connect = async {
        let wait = Duration::from_millis(if has_agent { 2500 } else { 10_000 });
        match tokio::time::timeout(wait, TcpStream::connect((dev.host.as_str(), port))).await {
            Ok(Ok(sock)) => {
                let _ = sock.set_nodelay(true);
                return client::connect_stream(config.clone(), sock, handler).await.map_err(|e| e.to_string());
            }
            Ok(Err(e)) if !has_agent => return Err(format!("CONNECT:{e}")),
            Err(_) if !has_agent => return Err("TIMEOUT".to_string()),
            _ => {}
        }
        ssh_emit(&app, &sid, "info", "Connecting through Fleet Agent…".to_string());
        let s = open_stream(&app, &dev.id, port).await.map_err(|e| format!("CONNECT:{}", e.trim_start_matches("AGENT:")))?;
        client::connect_stream(config, s, handler).await.map_err(|e| e.to_string())
    };
    let mut session = match tokio::time::timeout(Duration::from_secs(30), connect).await {
        Err(_) => return Err("TIMEOUT".into()),
        Ok(Err(e)) => {
            return Err(if *mismatch.lock().unwrap() {
                "HOSTKEY".into()
            } else if e.starts_with("CONNECT:") || e == "TIMEOUT" {
                e
            } else {
                format!("CONNECT:{e}")
            })
        }
        Ok(Ok(s)) => s,
    };
    if dev.host_key.is_empty() {
        let fp = seen.lock().unwrap().clone();
        let _g = app.lock.lock().unwrap();
        let mut list = app.read();
        if let Some(d) = list.iter_mut().find(|d| d.id == dev.id) {
            d.host_key = fp.clone();
            let _ = app.write(&list);
        }
        drop(_g);
        ssh_emit(&app, &sid, "info", format!("Trusted new host key {fp}"));
    }
    let mut authed = false;
    if !dev.key.trim().is_empty() {
        let pass = if dev.pass.is_empty() { None } else { Some(dev.pass.as_str()) };
        let key = keys::decode_secret_key(&dev.key, pass).map_err(|e| format!("Bad private key: {e}"))?;
        let hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();
        let r = session.authenticate_publickey(&dev.user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(|e| e.to_string())?;
        authed = r.success();
    }
    if !authed && !dev.pass.is_empty() {
        let r = session.authenticate_password(&dev.user, &dev.pass).await.map_err(|e| e.to_string())?;
        authed = r.success();
    }
    if !authed {
        return Err("AUTH".into());
    }
    let mut ch = session.channel_open_session().await.map_err(|e| e.to_string())?;
    ch.request_pty(true, "xterm-256color", cols, rows, 0, 0, &[]).await.map_err(|e| e.to_string())?;
    ch.request_shell(true).await.map_err(|e| e.to_string())?;
    loop {
        tokio::select! {
            msg = ch.wait() => match msg {
                Some(ChannelMsg::Data { data }) => ssh_emit(&app, &sid, "data", B64.encode(&data[..])),
                Some(ChannelMsg::ExtendedData { data, .. }) => ssh_emit(&app, &sid, "data", B64.encode(&data[..])),
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => break,
                _ => {}
            },
            cmd = rx.recv() => match cmd {
                Some(Cmd::Data(d)) => { ch.data(&d[..]).await.map_err(|e| e.to_string())?; }
                Some(Cmd::Resize(c, r)) => { let _ = ch.window_change(c, r, 0, 0).await; }
                Some(Cmd::Close) | None => break,
            }
        }
    }
    let _ = ch.close().await;
    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    Ok(())
}

// ---------- commands ----------

fn s(a: &Value, k: &str) -> String {
    a[k].as_str().unwrap_or("").to_string()
}

fn wake(mac: &str) -> Result<(), String> {
    let parts: Vec<&str> = mac.trim().split(|c| c == ':' || c == '-').collect();
    if parts.len() != 6 {
        return Err("MAC address must look like AA:BB:CC:DD:EE:FF".into());
    }
    let mut m = [0u8; 6];
    for (i, p) in parts.iter().enumerate() {
        m[i] = u8::from_str_radix(p, 16).map_err(|_| "Bad MAC address".to_string())?;
    }
    let mut pkt = vec![0xFFu8; 6];
    for _ in 0..16 {
        pkt.extend_from_slice(&m);
    }
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    sock.set_broadcast(true).map_err(|e| e.to_string())?;
    for port in [9u16, 7] {
        sock.send_to(&pkt, ("255.255.255.255", port)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn call(app: &Arc<App>, ws: u64, out: &mpsc::UnboundedSender<Message>, cmd: &str, a: &Value) -> Reply {
    match cmd {
        "list_devices" => {
            let _g = app.lock.lock().unwrap();
            Ok(serde_json::to_value(app.read()).unwrap_or(Value::Null))
        }
        "save_device" => {
            let mut device: Device = serde_json::from_value(a["device"].clone()).map_err(|e| e.to_string())?;
            let _g = app.lock.lock().unwrap();
            let mut list = app.read();
            if device.id.is_empty() {
                device.id = uuid::Uuid::new_v4().to_string();
            }
            if device.ssh_port == 0 {
                device.ssh_port = 22;
            }
            match list.iter_mut().find(|d| d.id == device.id) {
                Some(old) => {
                    if old.host != device.host || old.ssh_port != device.ssh_port {
                        device.host_key.clear();
                    } else {
                        device.host_key = old.host_key.clone();
                    }
                    *old = device;
                }
                None => list.push(device),
            }
            app.write(&list)?;
            Ok(Value::Null)
        }
        "forget_host_key" => {
            let _g = app.lock.lock().unwrap();
            let mut list = app.read();
            if let Some(d) = list.iter_mut().find(|d| d.id == s(a, "id")) {
                d.host_key.clear();
            }
            app.write(&list)?;
            Ok(Value::Null)
        }
        "delete_device" => {
            let _g = app.lock.lock().unwrap();
            let mut list = app.read();
            list.retain(|d| d.id != s(a, "id"));
            app.write(&list)?;
            Ok(Value::Null)
        }
        "check_port" => {
            let port = a["port"].as_u64().unwrap_or(0) as u16;
            let fut = TcpStream::connect((s(a, "host"), port));
            Ok(json!(matches!(tokio::time::timeout(Duration::from_millis(2000), fut).await, Ok(Ok(_)))))
        }
        "wake" => wake(&s(a, "mac")).map(|_| Value::Null),
        // 3D printers: the work is in the fleet-printers crate (shared with the app and the agent), and it waits
        "printer_call" => {
            let (cfg, method, params) = (a["cfg"].clone(), s(a, "method"), a["params"].clone());
            tokio::task::spawn_blocking(move || fleet_printers::call(&cfg, &method, &params)).await.map_err(|e| e.to_string())?
        }
        "agent_call" => agent_call(app, &s(a, "id"), &s(a, "method"), a["params"].clone()).await,
        "agent_sink" => {
            let id = s(a, "id");
            let ch = a["onFrame"]["__ch"].as_u64().ok_or("No channel")? as u32;
            conn_for(app, &id).await?;
            app.sinks.lock().unwrap().insert(id, (ws, ch, out.clone()));
            Ok(Value::Null)
        }
        "agent_close" => {
            app.conns.lock().unwrap().remove(&s(a, "id"));
            Ok(Value::Null)
        }
        "agent_send" => {
            let c = conn_for(app, &s(a, "id")).await?;
            let r = c.tx.lock().await.send(&Msg::Req { id: 0, method: s(a, "method"), params: a["params"].clone() }).await;
            if r.is_err() {
                c.dead.store(true, Ordering::Relaxed);
                return Err("AGENT:The connection to the machine was lost".into());
            }
            Ok(Value::Null)
        }
        "agent_send_all" => {
            let c = conn_for(app, &s(a, "id")).await?;
            let msgs: Vec<Msg> = a["batch"]
                .as_array()
                .map(|b| b.iter().map(|x| Msg::Req { id: 0, method: x[0].as_str().unwrap_or("").to_string(), params: x[1].clone() }).collect())
                .unwrap_or_default();
            let r = c.tx.lock().await.send_all(&msgs).await;
            if r.is_err() {
                c.dead.store(true, Ordering::Relaxed);
                return Err("AGENT:The connection to the machine was lost".into());
            }
            Ok(Value::Null)
        }
        "agent_route" => Ok(json!(match app.conns.lock().unwrap().get(&s(a, "id")) {
            Some(c) if !c.dead.load(Ordering::Relaxed) => c.route,
            _ => "",
        })),
        "agent_ping" => {
            let id = s(a, "id");
            let live = app.conns.lock().unwrap().get(&id).map(|c| !c.dead.load(Ordering::Relaxed)).unwrap_or(false);
            if !live {
                let d = app.read().into_iter().find(|d| d.id == id);
                let remote = d.map(|d| !d.ts_host.trim().is_empty() && d.ts_host.trim() != d.host.trim()).unwrap_or(false);
                if !remote {
                    return Ok(json!(false));
                }
            }
            let c = match conn_for(app, &id).await {
                Ok(c) => c,
                Err(_) => return Ok(json!(false)),
            };
            Ok(json!(once(&c, "hello", Value::Null, Duration::from_secs(6)).await.is_ok()))
        }
        "ssh_open" => {
            let id = s(a, "id");
            let mut dev = app.read().into_iter().find(|d| d.id == id).ok_or("Unknown device")?;
            let p = s(a, "pass");
            if !p.is_empty() {
                dev.pass = p;
            }
            let sid = uuid::Uuid::new_v4().to_string();
            let (tx, rx) = mpsc::unbounded_channel();
            app.ssh.lock().unwrap().insert(sid.clone(), tx);
            let (app2, sid2) = (app.clone(), sid.clone());
            let (cols, rows) = (a["cols"].as_u64().unwrap_or(80) as u32, a["rows"].as_u64().unwrap_or(24) as u32);
            tokio::spawn(async move {
                let res = run_ssh(app2.clone(), sid2.clone(), dev, cols, rows, rx).await;
                app2.ssh.lock().unwrap().remove(&sid2);
                match res {
                    Ok(()) => ssh_emit(&app2, &sid2, "close", String::new()),
                    Err(e) => ssh_emit(&app2, &sid2, "error", e),
                }
            });
            Ok(json!(sid))
        }
        "ssh_input" | "ssh_resize" | "ssh_close" => {
            let c = match cmd {
                "ssh_input" => Cmd::Data(s(a, "data").into_bytes()),
                "ssh_resize" => Cmd::Resize(a["cols"].as_u64().unwrap_or(80) as u32, a["rows"].as_u64().unwrap_or(24) as u32),
                _ => Cmd::Close,
            };
            if let Some(tx) = app.ssh.lock().unwrap().get(&s(a, "sid")) {
                let _ = tx.send(c);
            }
            Ok(Value::Null)
        }
        _ => Err(format!("{cmd} is not available in the browser version")),
    }
}

// ---------- password and sessions ----------

fn hash_pw(salt: &str, pw: &str) -> String {
    let mut h = Blake2s256::new();
    h.update(salt.as_bytes());
    h.update(pw.as_bytes());
    let mut d = h.finalize();
    for _ in 0..50_000 {
        let mut n = Blake2s256::new();
        n.update(d);
        n.update(salt.as_bytes());
        d = n.finalize();
    }
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn cookie_of(h: &HeaderMap) -> Option<String> {
    let c = h.get(header::COOKIE)?.to_str().ok()?;
    c.split(';').filter_map(|p| p.trim().strip_prefix("fleet_s=")).next().map(String::from)
}

fn authed(app: &App, h: &HeaderMap) -> bool {
    cookie_of(h).map(|t| app.tokens.lock().unwrap().contains(&t)).unwrap_or(false)
}

fn save_tokens(app: &App) {
    let t: Vec<String> = app.tokens.lock().unwrap().iter().cloned().collect();
    let p = app.dir.join("sessions.txt");
    let _ = std::fs::write(&p, t.join("\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

async fn api_auth(State(app): State<Arc<App>>, h: HeaderMap) -> impl IntoResponse {
    let set = app.dir.join("auth.json").exists();
    let st = if authed(&app, &h) { "ok" } else if set { "login" } else { "setup" };
    Json(json!({ "state": st }))
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn api_login(State(app): State<Arc<App>>, h: HeaderMap, Json(b): Json<LoginBody>) -> Response {
    let path = app.dir.join("auth.json");
    if b.password.len() > 1024 {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "That password is too long." }))).into_response();
    }
    if let Some(until) = app.fails.lock().unwrap().1 {
        if std::time::Instant::now() < until {
            return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "Too many wrong passwords. Wait a few minutes and try again." }))).into_response();
        }
    }
    let stored: Option<Value> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok());
    let ok = match stored {
        Some(v) => {
            let salt = v["salt"].as_str().unwrap_or("");
            let ok = hash_pw(salt, &b.password) == v["hash"].as_str().unwrap_or("-");
            {
                let mut f = app.fails.lock().unwrap();
                if ok {
                    *f = (0, None);
                } else {
                    f.0 += 1;
                    if f.0 >= 8 {
                        *f = (0, Some(std::time::Instant::now() + Duration::from_secs(300)));
                    }
                }
            }
            if !ok {
                tokio::time::sleep(Duration::from_millis(1200)).await; // slows guessing down
            }
            ok
        }
        None => {
            if b.password.chars().count() < 8 {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Use at least 8 characters." }))).into_response();
            }
            let salt = uuid::Uuid::new_v4().to_string();
            let v = json!({ "salt": salt, "hash": hash_pw(&salt, &b.password) });
            let _ = std::fs::write(&path, v.to_string());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            true
        }
    };
    if !ok {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Wrong password." }))).into_response();
    }
    let tok = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    app.tokens.lock().unwrap().insert(tok.clone());
    save_tokens(&app);
    let secure = h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https");
    let cookie = format!("fleet_s={tok}; Path=/; HttpOnly; SameSite=Strict; Max-Age=31536000{}", if secure { "; Secure" } else { "" });
    ([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response()
}

async fn api_logout(State(app): State<Arc<App>>, h: HeaderMap) -> impl IntoResponse {
    if let Some(t) = cookie_of(&h) {
        app.tokens.lock().unwrap().remove(&t);
        save_tokens(&app);
    }
    Json(json!({ "ok": true }))
}

// ---------- pages and the WebSocket ----------

fn mime(p: &str) -> &'static str {
    match p.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// What every answer tells the browser, so that the page keeps to itself: it may not be shown inside another
/// site's page (no clicks stolen through a frame), runs scripts from here only (nothing injected runs), talks to
/// this address only, hands its address to no other site, and files are taken as the type they are sent as.
async fn guard(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    // the live connection goes to this same address; some browsers want that written out for ws:// and wss://
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))).map(String::from);
    let mut r = next.run(req).await;
    let ws = host.map(|h| format!(" ws://{h} wss://{h}")).unwrap_or_default();
    let csp = format!("default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'{ws}; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'");
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert("cross-origin-opener-policy", HeaderValue::from_static("same-origin"));
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    h.insert("permissions-policy", HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=(), usb=(), serial=(), bluetooth=()"));
    r
}

async fn page(State(app): State<Arc<App>>, h: HeaderMap, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if path.contains("..") || path.contains('\\') {
        return StatusCode::NOT_FOUND.into_response();
    }
    if path == "login.js" {
        return ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], LOGIN_JS).into_response();
    }
    let ok = authed(&app, &h);
    if path == "index.html" {
        if !ok {
            return ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], LOGIN).into_response();
        }
        return match tokio::fs::read_to_string(app.www.join("index.html")).await {
            Ok(t) => {
                let t = t.replace("<script src=\"config.js\"></script>", "<script src=\"web.js\"></script><script src=\"config.js\"></script>").replace("</head>", "<meta name=\"apple-mobile-web-app-capable\" content=\"yes\"><meta name=\"apple-mobile-web-app-title\" content=\"Fleet\"><meta name=\"apple-mobile-web-app-status-bar-style\" content=\"black-translucent\"><link rel=\"apple-touch-icon\" href=\"web-icon.png\"><link rel=\"manifest\" href=\"manifest.webmanifest\"></head>");
                ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], t).into_response()
            }
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        };
    }
    match tokio::fs::read(app.www.join(path)).await {
        Ok(b) => Response::builder().header(header::CONTENT_TYPE, mime(path)).header(header::CACHE_CONTROL, "no-cache").body(Body::from(b)).unwrap(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn ws_route(State(app): State<Arc<App>>, h: HeaderMap, up: WebSocketUpgrade) -> Response {
    if !authed(&app, &h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // only this site's own pages may connect (the cookie is SameSite=Strict as well; this is the second lock)
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        // compare names without ports; behind a proxy that rewrites Host to a loopback address there is nothing to compare
        let name = |x: &str| x.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(n, _)| n).unwrap_or(x).to_ascii_lowercase();
        let o = name(origin.split("://").nth(1).unwrap_or(""));
        let fwd = h.get("x-forwarded-host").and_then(|v| v.to_str().ok()).map(name).unwrap_or_default();
        let hn = name(host);
        let local = hn == "localhost" || hn.starts_with("127.") || hn == "[::1]";
        if !local && o != hn && o != fwd {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    up.max_message_size(8 << 20).on_upgrade(move |sock| ws_run(app, sock))
}

async fn ws_run(app: Arc<App>, sock: WebSocket) {
    let me = app.next_ws.fetch_add(1, Ordering::Relaxed);
    let (mut wtx, mut wrx) = sock.split();
    let (out, mut outrx) = mpsc::unbounded_channel::<Message>();
    let mut ev = app.ev.subscribe();
    let out2 = out.clone();
    let pump = tokio::spawn(async move {
        loop {
            tokio::select! {
                m = outrx.recv() => match m { Some(m) => { if wtx.send(m).await.is_err() { break; } } None => break },
                e = ev.recv() => match e {
                    Ok(t) => { if wtx.send(Message::Text(t.into())).await.is_err() { break; } }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                },
            }
        }
    });
    while let Some(Ok(m)) = wrx.next().await {
        let Message::Text(t) = m else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
        let (app2, out3) = (app.clone(), out2.clone());
        tokio::spawn(async move {
            let i = v["i"].clone();
            let r = call(&app2, me, &out3, v["c"].as_str().unwrap_or(""), &v["a"]).await;
            let msg = match r {
                Ok(x) => json!({ "i": i, "ok": x }),
                Err(e) => json!({ "i": i, "err": e }),
            };
            let _ = out3.send(Message::Text(msg.to_string().into()));
        });
    }
    app.sinks.lock().unwrap().retain(|_, (w, _, _)| *w != me);
    pump.abort();
}

#[tokio::main]
async fn main() {
    let arg = |n: &str, d: &str| std::env::var(n).unwrap_or_else(|_| d.to_string());
    let dir = PathBuf::from(arg("FLEET_WEB_DATA", &format!("{}/.local/share/fleet-web", std::env::var("HOME").unwrap_or_default())));
    let www = PathBuf::from(arg("FLEET_WEB_WWW", "./www"));
    let bind = arg("FLEET_WEB_BIND", "0.0.0.0:47810");
    std::fs::create_dir_all(&dir).expect("data folder");
    fleet_printers::set_dir(dir.join("printers"));
    #[cfg(unix)]
    {
        // passwords, keys and sessions live here: only this user may look
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let tokens: HashSet<String> = std::fs::read_to_string(dir.join("sessions.txt")).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(String::from).collect();
    let (ev, _) = broadcast::channel(512);
    let app = Arc::new(App {
        dir,
        www,
        lock: Mutex::new(()),
        conns: Mutex::new(HashMap::new()),
        gates: Mutex::new(HashMap::new()),
        sinks: Mutex::new(HashMap::new()),
        ssh: Mutex::new(HashMap::new()),
        ev,
        tokens: Mutex::new(tokens),
        fails: Mutex::new((0, None)),
        next_ws: AtomicU64::new(1),
    });
    let router = Router::new()
        .route("/api/auth", get(api_auth))
        .route("/api/login", post(api_login))
        .route("/api/logout", post(api_logout))
        .route("/ws", get(ws_route))
        .fallback(get(page))
        .layer(axum::middleware::from_fn(guard))
        .with_state(app);
    let l = tokio::net::TcpListener::bind(&bind).await.expect("bind");
    println!("Fleet Web on http://{bind}");
    axum::serve(l, router).await.unwrap();
}
