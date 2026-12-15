//! The app's side of Fleet Agent: one encrypted connection per machine, request/response calls,
//! and a stream of screen frames that is forwarded to the web UI.
use crate::AppState;
use fleet_proto::{connect, connect_ws, key_from_string, Msg, Sender, PORT};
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
    AppHandle, Emitter, State,
};
use tokio::sync::{oneshot, Mutex as AMutex};

type Reply = Result<Value, String>;

pub struct Conn {
    tx: AMutex<Sender>,
    pending: Mutex<HashMap<u32, oneshot::Sender<Reply>>>,
    next: AtomicU32,
    sink: Mutex<Option<Channel<InvokeResponseBody>>>,
    dead: AtomicBool,
    tunnel: bool,
}

#[derive(Default)]
pub struct Agents {
    conns: Mutex<HashMap<String, Arc<Conn>>>,
}

async fn conn_for(app: &AppHandle, st: &AppState, ag: &Agents, id: &str) -> Result<Arc<Conn>, String> {
    if let Some(c) = ag.conns.lock().unwrap().get(id) {
        if !c.dead.load(Ordering::Relaxed) {
            return Ok(c.clone());
        }
    }
    let dev = st.read().into_iter().find(|d| d.id == id).ok_or("Unknown machine")?;
    let key = key_from_string(&dev.agent_key).ok_or("This machine is not paired with Fleet Agent yet. Scan its QR code (run fleet-qr on it).")?;
    let port = if dev.agent_port == 0 { PORT } else { dev.agent_port };
    // On the home network the direct connection wins. Away from home it fails fast, and the tunnel takes over.
    let host = dev.agent_host.trim().trim_start_matches("https://").trim_start_matches("wss://").trim_end_matches('/').to_string();
    let (tx, mut rx, tunnel) = if host.is_empty() {
        let (t, r) = connect((dev.host.as_str(), port), &key, Duration::from_secs(6)).await.map_err(|e| format!("AGENT:{}", e))?;
        (t, r, false)
    } else {
        match connect((dev.host.as_str(), port), &key, Duration::from_millis(2500)).await {
            Ok((t, r)) => (t, r, false),
            Err(lan) => match connect_ws(&format!("wss://{host}"), &key, Duration::from_secs(12)).await {
                Ok((t, r)) => (t, r, true),
                Err(e) => return Err(format!("AGENT:{}", if lan.to_string().contains("pairing key") { lan.to_string() } else { format!("Could not reach it through the tunnel ({e})") })),
            },
        }
    };
    let c = Arc::new(Conn { tx: AMutex::new(tx), pending: Mutex::new(HashMap::new()), next: AtomicU32::new(1), sink: Mutex::new(None), dead: AtomicBool::new(false), tunnel });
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
                Ok(Msg::Frame { w, h, jpeg }) => {
                    if let Some(sink) = c2.sink.lock().unwrap().as_ref() {
                        let mut b = Vec::with_capacity(4 + jpeg.len());
                        b.extend_from_slice(&w.to_be_bytes());
                        b.extend_from_slice(&h.to_be_bytes());
                        b.extend_from_slice(&jpeg);
                        let _ = sink.send(InvokeResponseBody::Raw(b));
                    }
                }
                Ok(Msg::Event { name, data }) => {
                    let _ = app2.emit("agent-event", serde_json::json!({"id": id2, "name": name, "data": data}));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        c2.dead.store(true, Ordering::Relaxed);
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
    let c = conn_for(&app, &st, &ag, &id).await?;
    *c.sink.lock().unwrap() = Some(on_frame);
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

/// "lan" or "tunnel" for a live connection, "" if there is none.
#[tauri::command]
pub fn agent_route(ag: State<'_, Agents>, id: String) -> String {
    match ag.conns.lock().unwrap().get(&id) {
        Some(c) if !c.dead.load(Ordering::Relaxed) => (if c.tunnel { "tunnel" } else { "lan" }).to_string(),
        _ => String::new(),
    }
}

/// Is the machine reachable through its agent (directly or through the tunnel)?
#[tauri::command]
pub async fn agent_ping(app: AppHandle, st: State<'_, AppState>, ag: State<'_, Agents>, id: String) -> Result<bool, String> {
    let c = match conn_for(&app, &st, &ag, &id).await {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    Ok(once(&c, "hello", Value::Null, Duration::from_secs(6)).await.is_ok())
}
