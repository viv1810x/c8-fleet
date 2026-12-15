//! The app's side of Fleet Agent: one encrypted connection per machine, request/response calls,
//! and a stream of screen frames that is forwarded to the web UI.
use crate::AppState;
use fleet_proto::{connect, connect_relay, connect_ws, key_from_string, Msg, Sender, PORT};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{
    ipc::{Channel, InvokeResponseBody},
    AppHandle, Emitter, Manager, State,
};
use tokio::sync::{oneshot, Mutex as AMutex};

type Reply = Result<Value, String>;

pub struct Conn {
    tx: AMutex<Sender>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Reply>>>,
    next: AtomicU32,
    sink: Mutex<Option<Channel<InvokeResponseBody>>>,
    dead: AtomicBool,
    route: &'static str,
    /// Forwarded TCP connections (SSH): channel -> bytes for the local stream. `early` holds data that arrived first.
    chans: Mutex<ChanState>,
}

#[derive(Default)]
struct ChanState {
    map: HashMap<u32, tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    early: HashMap<u32, Vec<Vec<u8>>>,
}

#[derive(Default)]
pub struct Agents {
    conns: Mutex<HashMap<String, Arc<Conn>>>,
    /// one at a time per machine while a connection is being made, so a burst of calls shares one connection
    gates: Mutex<HashMap<String, Arc<AMutex<()>>>>,
    /// where each machine's screen pictures go; kept here (not on the connection) so a reconnect never loses it
    sinks: Mutex<HashMap<String, Channel<InvokeResponseBody>>>,
}

fn local_v4() -> Option<std::net::Ipv4Addr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v) => Some(v),
        _ => None,
    }
}

/// True when the machine's address is on the same home network as this device (same private /24 or 10.x / 172.16 / 192.168 block).
fn same_network(host: &str) -> bool {
    let (Some(me), Ok(them)) = (local_v4(), host.parse::<std::net::Ipv4Addr>()) else { return false };
    if !them.is_private() || !me.is_private() {
        return false;
    }
    let (a, b) = (me.octets(), them.octets());
    a[0] == b[0] && a[1] == b[1] && (a[2] == b[2] || a[0] == 10)
}

async fn conn_for(app: &AppHandle, st: &AppState, ag: &Agents, id: &str) -> Result<Arc<Conn>, String> {
    if let Some(c) = ag.conns.lock().unwrap().get(id) {
        if !c.dead.load(Ordering::Relaxed) {
            return Ok(c.clone());
        }
    }
    let gate = ag.gates.lock().unwrap().entry(id.to_string()).or_default().clone();
    let _turn = gate.lock().await;
    if let Some(c) = ag.conns.lock().unwrap().get(id) {
        if !c.dead.load(Ordering::Relaxed) {
            return Ok(c.clone());
        }
    }
    let dev = st.read().into_iter().find(|d| d.id == id).ok_or("Unknown machine")?;
    let key = key_from_string(&dev.agent_key).ok_or("This machine is not paired with Fleet Agent yet. Scan its QR code (run fleet-qr on it).")?;
    let port = if dev.agent_port == 0 { PORT } else { dev.agent_port };
    // 1) On the home network the direct connection wins and answers at once.
    // 2) Away from home it fails fast, then your own tunnel is tried (if you set one up).
    // 3) Then the built-in Fleet relay, which needs no setup.
    let host = dev.agent_host.trim().trim_start_matches("https://").trim_start_matches("wss://").trim_end_matches('/').to_string();
    let relay = Some(dev.agent_relay.trim().to_string()).filter(|r| !r.is_empty()).or_else(fleet_proto::default_relay);
    // "Away from home" choice per machine: both (default), Cloudflare only, or Tailscale only.
    let pref = dev.remote.as_str();
    let ts = Some(dev.ts_host.trim().to_string()).filter(|t| !t.is_empty() && pref != "cloudflare");
    let (host, relay) = if pref == "tailscale" { (String::new(), None) } else { (host, relay) };
    // On the same Wi-Fi as the machine only the direct connection is used, so nothing goes through a tunnel or the relay.
    let at_home = same_network(dev.host.trim());
    let remote = (!host.is_empty() || relay.is_some() || ts.is_some()) && !at_home;
    let lan = connect((dev.host.as_str(), port), &key, Duration::from_millis(if at_home { 8000 } else if remote { 2500 } else { 6000 })).await;
    let (tx, mut rx, route) = match lan {
        Ok((t, r)) => (t, r, "lan"),
        Err(lan_err) => {
            let wrong_key = lan_err.to_string().contains("pairing key");
            if !remote || wrong_key {
                return Err(format!("AGENT:{lan_err}"));
            }
            let mut last = lan_err.to_string();
            let mut got = None;
            if let Some(t) = &ts {
                match connect((t.as_str(), port), &key, Duration::from_secs(4)).await {
                    Ok((tx, rx)) => got = Some((tx, rx, "tailscale")),
                    Err(e) => last = format!("Could not reach it over Tailscale ({e}). Is Tailscale on, on both devices?"),
                }
            }
            if got.is_none() && !host.is_empty() {
                match connect_ws(&format!("wss://{host}"), &key, Duration::from_secs(12)).await {
                    Ok((t, r)) => got = Some((t, r, "tunnel")),
                    Err(e) => last = format!("Could not reach it through the tunnel ({e})"),
                }
            }
            if got.is_none() {
                if let Some(url) = &relay {
                    match connect_relay(url, &key, Duration::from_secs(15)).await {
                        Ok((t, r)) => got = Some((t, r, "relay")),
                        Err(e) => {
                            let m = e.to_string();
                            last = if m.contains("1013") || m.contains("offline") || m.contains("handshake") { "It looks offline, or its Fleet Agent is not connected to the relay".to_string() } else { format!("Could not reach it through the relay ({m})") };
                        }
                    }
                }
            }
            match got {
                Some(g) => g,
                None => return Err(format!("AGENT:{last}")),
            }
        }
    };
    let c = Arc::new(Conn { tx: AMutex::new(tx), pending: Mutex::new(HashMap::new()), next: AtomicU32::new(1), sink: Mutex::new(None), dead: AtomicBool::new(false), route, chans: Mutex::new(ChanState::default()) });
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
                    let ag2 = app2.state::<Agents>();
                    let sinks = ag2.sinks.lock().unwrap();
                    if let Some(sink) = sinks.get(&id2) {
                        let mut b = Vec::with_capacity(5 + jpeg.len());
                        b.push(mon);
                        b.extend_from_slice(&w.to_be_bytes());
                        b.extend_from_slice(&h.to_be_bytes());
                        b.extend_from_slice(&jpeg);
                        let _ = sink.send(InvokeResponseBody::Raw(b));
                    }
                }
                Ok(Msg::Event { name, data }) => {
                    let _ = app2.emit("agent-event", serde_json::json!({"id": id2, "name": name, "data": data}));
                }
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
        let _ = app2.emit("agent-closed", serde_json::json!({"id": id2}));
    });
    ag.conns.lock().unwrap().insert(id.to_string(), c.clone());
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

#[tauri::command]
pub async fn agent_call(app: AppHandle, st: State<'_, AppState>, ag: State<'_, Agents>, id: String, method: String, params: Option<Value>) -> Reply {
    let wait = Duration::from_secs(if method == "screen.start" { 130 } else { 30 });
    let params = params.unwrap_or(Value::Null);
    let c = conn_for(&app, &st, &ag, &id).await?;
    match once(&c, &method, params.clone(), wait).await {
        Err(e) if e.starts_with("AGENT:The connection") => {
            // the connection was stale; open a fresh one and try once more
            let c = conn_for(&app, &st, &ag, &id).await?;
            once(&c, &method, params, wait).await
        }
        r => r,
    }
}

/// Where screen frames go. Call before `screen.start`.
#[tauri::command]
pub async fn agent_sink(app: AppHandle, st: State<'_, AppState>, ag: State<'_, Agents>, id: String, on_frame: Channel<InvokeResponseBody>) -> Result<(), String> {
    let _ = conn_for(&app, &st, &ag, &id).await?;
    ag.sinks.lock().unwrap().insert(id, on_frame);
    Ok(())
}

#[tauri::command]
pub fn agent_close(ag: State<'_, Agents>, id: String) {
    ag.conns.lock().unwrap().remove(&id);
}

/// Fire and forget (pointer moves, key presses): no answer is waited for.
#[tauri::command]
pub async fn agent_send(app: AppHandle, st: State<'_, AppState>, ag: State<'_, Agents>, id: String, method: String, params: Option<Value>) -> Result<(), String> {
    let c = conn_for(&app, &st, &ag, &id).await?;
    let r = c.tx.lock().await.send(&Msg::Req { id: 0, method, params: params.unwrap_or(Value::Null) }).await;
    if r.is_err() {
        c.dead.store(true, Ordering::Relaxed);
        return Err("AGENT:The connection to the machine was lost".into());
    }
    Ok(())
}

/// Saves a downloaded file into the Downloads folder (desktop). Chunks are appended in order.
#[tauri::command]
pub fn save_chunk(name: String, data: String, first: bool) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};
    use std::io::Write;
    let safe: String = name.chars().map(|c| if c == '/' || c == '\\' || c == '\0' { '_' } else { c }).collect();
    let dir = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(if safe.is_empty() { "download".into() } else { safe });
    let bytes = B64.decode(data).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).append(!first).truncate(first).open(&path).map_err(|e| e.to_string())?;
    f.write_all(&bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

/// "lan", "tailscale", "tunnel" or "relay" for a live connection, "" if there is none.
#[tauri::command]
pub fn agent_route(ag: State<'_, Agents>, id: String) -> String {
    match ag.conns.lock().unwrap().get(&id) {
        Some(c) if !c.dead.load(Ordering::Relaxed) => c.route.to_string(),
        _ => String::new(),
    }
}

/// Is the machine reachable through its agent (directly or through the tunnel)?
#[tauri::command]
pub async fn agent_ping(app: AppHandle, st: State<'_, AppState>, ag: State<'_, Agents>, id: String) -> Result<bool, String> {
    // Nothing to try beyond what the direct port check already did? Then don't bother.
    let live = ag.conns.lock().unwrap().get(&id).map(|c| !c.dead.load(Ordering::Relaxed)).unwrap_or(false);
    if !live {
        let d = st.read().into_iter().find(|d| d.id == id);
        let remote = d.map(|d| !d.ts_host.trim().is_empty() || (d.remote != "tailscale" && (!d.agent_host.trim().is_empty() || !d.agent_relay.trim().is_empty() || fleet_proto::default_relay().is_some()))).unwrap_or(false);
        if !remote {
            return Ok(false);
        }
    }
    let c = match conn_for(&app, &st, &ag, &id).await {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    Ok(once(&c, "hello", Value::Null, Duration::from_secs(6)).await.is_ok())
}

/// A byte stream to a port on the machine (normally its SSH server), carried over the agent connection, so the
/// terminal works from anywhere the agent does. Hands back one end of an in-memory pipe for the SSH client to use.
pub async fn open_stream(app: &AppHandle, id: &str, port: u16) -> Result<tokio::io::DuplexStream, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let st = app.state::<AppState>();
    let ag = app.state::<Agents>();
    let c = conn_for(app, &st, &ag, id).await?;
    let res = once(&c, "tcp.open", serde_json::json!({ "port": port }), Duration::from_secs(15)).await?;
    let ch = res["ch"].as_u64().ok_or("The machine did not open the connection")? as u32;
    let (rtx, mut rrx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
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
