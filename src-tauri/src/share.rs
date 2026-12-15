//! Phone screen sharing without adb. The phone app streams its screen to the computer app over an encrypted link
//! (Noise, with a key made when they were paired), and the computer sends taps, swipes and keys back.
//!
//! Computer side: a listener on SESSION_PORT; every paired phone that connects becomes a "session" the web UI can view.
//! Phone side: `phone_share_run` connects out to the computer and bridges to the Android screen-capture service
//! (Kotlin) over a private loopback socket.
use crate::link::Link;
use fleet_proto::{accept_stream, connect_stream, key_from_string, phone_id, Msg, Sender};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tauri::{
    ipc::{Channel, InvokeResponseBody},
    AppHandle, Emitter, State,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch, Mutex as AMutex},
};

pub const SESSION_PORT: u16 = 47804;
const LOOPBACK: &str = "127.0.0.1:47805";

// ---------------------------------------------------------------- computer side

struct Sess {
    tx: AMutex<Sender>,
    sink: Mutex<Option<Channel<InvokeResponseBody>>>,
    info: Mutex<Value>,
    last: Mutex<Option<Vec<u8>>>,
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<Sess>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Sess>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Starts the listener phones connect to (computer app only).
pub fn start(app: AppHandle, link: Link) {
    tauri::async_runtime::spawn(async move {
        let l = match TcpListener::bind(("0.0.0.0", SESSION_PORT)).await {
            Ok(l) => l,
            Err(_) => return, // port busy: phone screens just won't be available
        };
        loop {
            let Ok((sock, _)) = l.accept().await else { continue };
            let (app, link) = (app.clone(), link.clone());
            tauri::async_runtime::spawn(async move { handle(app, link, sock).await });
        }
    });
}

async fn handle(app: AppHandle, link: Link, mut sock: TcpStream) {
    let _ = sock.set_nodelay(true);
    let mut id = [0u8; 16];
    if tokio::time::timeout(Duration::from_secs(5), sock.read_exact(&mut id)).await.is_err() {
        return;
    }
    let id = String::from_utf8_lossy(&id).to_string();
    let found = link.phones.lock().unwrap().iter().filter_map(|p| key_from_string(&p.key).map(|k| (p.token.clone(), p.name.clone(), k))).find(|(_, _, k)| phone_id(k) == id);
    let Some((token, name, key)) = found else {
        eprintln!("fleet: a phone connected to the sharing port but is not paired with this computer (id {id})");
        tokio::time::sleep(Duration::from_secs(1)).await;
        return;
    };
    let Ok((tx, mut rx)) = accept_stream(sock, &key, Duration::from_secs(8)).await else { return };
    let sess = Arc::new(Sess { tx: AMutex::new(tx), sink: Mutex::new(None), info: Mutex::new(json!({})), last: Mutex::new(None) });
    sessions().lock().unwrap().insert(token.clone(), sess.clone());
    let _ = app.emit("phone-session", json!({"token": token, "up": true, "name": name}));
    loop {
        match rx.recv().await {
            Ok(Msg::Frame { w, h, jpeg, .. }) => {
                let mut b = Vec::with_capacity(4 + jpeg.len());
                b.extend_from_slice(&w.to_be_bytes());
                b.extend_from_slice(&h.to_be_bytes());
                b.extend_from_slice(&jpeg);
                if let Some(s) = sess.sink.lock().unwrap().as_ref() {
                    let _ = s.send(InvokeResponseBody::Raw(b.clone()));
                }
                *sess.last.lock().unwrap() = Some(b);
            }
            Ok(Msg::Event { name, data }) => {
                if name == "state" {
                    *sess.info.lock().unwrap() = data.clone();
                }
                let _ = app.emit("phone-event", json!({"token": token, "name": name, "data": data}));
            }
            Ok(_) => {}
            Err(e) => { eprintln!("fleet: phone link ended on the computer: {e}"); break }
        }
    }
    let mut g = sessions().lock().unwrap();
    if g.get(&token).map(|s| Arc::ptr_eq(s, &sess)).unwrap_or(false) {
        g.remove(&token);
        drop(g);
        let _ = app.emit("phone-session", json!({"token": token, "up": false, "name": name}));
    }
}

/// What the computer knows about a phone before it shares: does it have a key, and is Fleet open on it right now.
#[tauri::command]
pub fn phone_status(link: State<Link>, token: String) -> Value {
    let has_key = link.phones.lock().unwrap().iter().any(|p| p.token == token && key_from_string(&p.key).is_some());
    json!({"hasKey": has_key, "seen": crate::link::seen_secs(&token)})
}

#[tauri::command]
pub fn phone_sessions() -> Vec<Value> {
    sessions().lock().unwrap().iter().map(|(t, s)| json!({"token": t, "info": s.info.lock().unwrap().clone()})).collect()
}

#[tauri::command]
pub fn phone_view(token: String, on_frame: Channel<InvokeResponseBody>) -> Result<(), String> {
    let s = sessions().lock().unwrap().get(&token).cloned().ok_or("That phone is not sharing its screen right now")?;
    if let Some(b) = s.last.lock().unwrap().clone() {
        let _ = on_frame.send(InvokeResponseBody::Raw(b));
    }
    *s.sink.lock().unwrap() = Some(on_frame);
    Ok(())
}

#[tauri::command]
pub fn phone_unview(token: String) {
    if let Some(s) = sessions().lock().unwrap().get(&token) {
        *s.sink.lock().unwrap() = None;
    }
}

#[tauri::command]
pub async fn phone_send(token: String, method: String, params: Option<Value>) -> Result<(), String> {
    let s = sessions().lock().unwrap().get(&token).cloned().ok_or("That phone is not sharing its screen right now")?;
    let mut tx = s.tx.lock().await;
    tx.send(&Msg::Req { id: 0, method, params: params.unwrap_or(Value::Null) }).await.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- phone side

static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Connects this phone to the computer it is paired with and bridges the screen-capture service to it.
/// Ends when either side stops.
#[tauri::command]
pub async fn phone_share_run(sh: State<'_, Link>, dir: Option<String>) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    if RUNNING.load(Ordering::SeqCst) {
        CANCEL.notify_waiters();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if !RUNNING.load(Ordering::SeqCst) {
                break;
            }
        }
    }
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("Still busy with the last try. Wait a moment and try again.".into());
    }
    let _g = Guard;
    let sh = sh.inner().clone();
    tokio::select! {
        r = phone_share_inner(sh, dir.map(std::path::PathBuf::from)) => r,
        _ = CANCEL.notified() => Ok(()),
    }
}

static CANCEL: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

async fn phone_share_inner(sh: Link, dir: Option<std::path::PathBuf>) -> Result<(), String> {
    // the capture service reads the token from its own files folder, so the phone tells us exactly where that is
    let tokdir = dir.unwrap_or_else(|| sh.dir.clone());
    let desk = crate::link::read_desk_pub(&sh).ok_or("This phone is not paired with a computer")?;
    let key = key_from_string(&desk.key).ok_or("Pair this phone with the computer again (it needs a new key)")?;

    // private socket for the Kotlin side, protected by a token only this app can read
    let token = uuid::Uuid::new_v4().simple().to_string();
    std::fs::write(tokdir.join("share.token"), &token).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(LOOPBACK).await.map_err(|e| format!("Could not prepare screen sharing: {e}"))?;

    // reach the computer
    let mut order = vec![desk.host.clone()];
    for h in &desk.hosts {
        if !order.contains(h) {
            order.push(h.clone());
        }
    }
    let mut stream = None;
    for h in &order {
        if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect((h.as_str(), SESSION_PORT))).await {
            stream = Some(s);
            break;
        }
    }
    let mut stream = stream.ok_or("Could not reach the computer. Is Fleet open on it, on the same network?")?;
    let _ = stream.set_nodelay(true);
    stream.write_all(phone_id(&key).as_bytes()).await.map_err(|e| e.to_string())?;
    let (mut tx, mut rx) = connect_stream(stream, &key, Duration::from_secs(8)).await.map_err(|_| "The computer did not accept this phone. Pair again if you reinstalled Fleet.".to_string())?;
    let _ = tx.send(&Msg::Event { name: "log".into(), data: json!({"m": "Phone connected. Waiting for you to allow screen sharing on the phone."}) }).await;

    // wait for the screen-capture service
    let (ksock, _) = tokio::time::timeout(Duration::from_secs(120), listener.accept())
        .await
        .map_err(|_| "Screen sharing was not allowed on the phone".to_string())?
        .map_err(|e| e.to_string())?;
    drop(listener);
    let (mut kr, mut kw) = tokio::io::split(ksock);
    let mut line = vec![0u8; token.len()];
    kr.read_exact(&mut line).await.map_err(|e| e.to_string())?;
    if line != token.as_bytes() {
        return Err("Screen sharing refused an unknown program".into());
    }

    let (ftx, mut frx) = watch::channel::<Option<(u16, u16, Vec<u8>)>>(None);
    let (etx, mut erx) = mpsc::unbounded_channel::<(String, Value)>();
    let mut reader = tokio::spawn(async move {
        loop {
            let mut head = [0u8; 5];
            if kr.read_exact(&mut head).await.is_err() {
                break;
            }
            let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            if len > 32 << 20 {
                break;
            }
            let mut p = vec![0u8; len];
            if kr.read_exact(&mut p).await.is_err() {
                break;
            }
            match head[0] {
                1 if p.len() > 4 => {
                    let (w, h) = (u16::from_be_bytes([p[0], p[1]]), u16::from_be_bytes([p[2], p[3]]));
                    let _ = ftx.send(Some((w, h, p[4..].to_vec())));
                }
                2 => {
                    if let Ok(v) = serde_json::from_slice::<Value>(&p) {
                        let _ = etx.send((v["n"].as_str().unwrap_or("").to_string(), v["d"].clone()));
                    }
                }
                _ => {}
            }
        }
    });

    loop {
        tokio::select! {
            r = frx.changed() => {
                if r.is_err() { eprintln!("fleet: capture closed"); break; }
                let f = frx.borrow_and_update().clone();
                if let Some((w, h, jpeg)) = f {
                    if tx.send(&Msg::Frame { mon: 0, w, h, jpeg }).await.is_err() { eprintln!("fleet: could not send a picture to the computer"); break; }
                }
            }
            Some((n, d)) = erx.recv() => {
                if tx.send(&Msg::Event { name: n, data: d }).await.is_err() { eprintln!("fleet: could not send an event to the computer"); break; }
            }
            m = rx.recv() => match m {
                Ok(Msg::Req { method, params, .. }) => {
                    let body = json!({"m": method, "p": params}).to_string();
                    let mut buf = (body.len() as u32).to_be_bytes().to_vec();
                    buf.extend_from_slice(body.as_bytes());
                    if kw.write_all(&buf).await.is_err() { eprintln!("fleet: capture service gone"); break; }
                }
                Ok(_) => {}
                Err(e) => { eprintln!("fleet: computer closed the link: {e}"); break }
            },
            _ = &mut reader => { eprintln!("fleet: capture service closed"); break }
        }
    }
    let stop = json!({"m": "stop"}).to_string();
    let mut buf = (stop.len() as u32).to_be_bytes().to_vec();
    buf.extend_from_slice(stop.as_bytes());
    let _ = kw.write_all(&buf).await;
    reader.abort();
    let _ = std::fs::remove_file(tokdir.join("share.token"));
    Ok(())
}
