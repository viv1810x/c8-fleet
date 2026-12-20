//! The phone's live link to the computer. The phone app keeps an encrypted connection (Noise, with a key made when
//! the two were paired) open to the computer app. Through it the computer sees the phone's battery and what is
//! playing, gets the phone's notifications (if that is turned on), and can press play / next / volume or make the
//! phone ring.
//!
//! Computer side: a listener on SESSION_PORT; every paired phone that connects becomes a "session".
//! Phone side: `phone_link_run` keeps connecting out to the computer and bridges to the Android background
//! service (Kotlin) over a private loopback socket.
use crate::link::Link;
use fleet_proto::{accept_stream, connect_stream, key_from_string, phone_id, Msg, Sender};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, Emitter, State};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc, Mutex as AMutex, Notify},
};

pub const SESSION_PORT: u16 = 47804;
const LOOPBACK: &str = "127.0.0.1:47805";

// ---------------------------------------------------------------- computer side

struct Sess {
    tx: AMutex<Sender>,
    info: Mutex<Value>,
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
            Err(_) => return, // port busy: phone controls just won't be available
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
    if tokio::time::timeout(Duration::from_secs(5), sock.read_exact(&mut id)).await.map(|r| r.is_err()).unwrap_or(true) {
        return;
    }
    let id = String::from_utf8_lossy(&id).to_string();
    let found = link.phones.lock().unwrap().iter().filter_map(|p| key_from_string(&p.key).map(|k| (p.token.clone(), p.name.clone(), k))).find(|(_, _, k)| phone_id(k) == id);
    let Some((token, name, key)) = found else {
        eprintln!("fleet: a phone connected but is not paired with this computer (id {id})");
        tokio::time::sleep(Duration::from_secs(1)).await;
        return;
    };
    let Ok((tx, mut rx)) = accept_stream(sock, &key, Duration::from_secs(8)).await else { return };
    let sess = Arc::new(Sess { tx: AMutex::new(tx), info: Mutex::new(json!({})) });
    sessions().lock().unwrap().insert(token.clone(), sess.clone());
    let _ = app.emit("phone-session", json!({"token": token, "up": true, "name": name}));
    // the phone says something at least every few seconds; silence means it left the network
    loop {
        match tokio::time::timeout(Duration::from_secs(20), rx.recv()).await {
            Ok(Ok(Msg::Event { name: ev, data })) => {
                if ev == "state" {
                    *sess.info.lock().unwrap() = data.clone();
                    let _ = app.emit("phone-event", json!({"token": token, "name": ev, "data": data}));
                } else if ev == "ping" {
                    // answer, so the phone can tell a live link from one that silently died
                    let mut tx = sess.tx.lock().await;
                    if tokio::time::timeout(Duration::from_secs(5), tx.send(&Msg::Event { name: "pong".into(), data: Value::Null })).await.map(|r| r.is_err()).unwrap_or(true) {
                        break;
                    }
                } else if ev == "notify" {
                    crate::link::show_notification(&data);
                } else if ev == "sync" {
                    // the phone sent the computers it knows about
                    let list = data["devices"].as_array().cloned().unwrap_or_default();
                    let (added, updated) = crate::merge_devices(&app, list);
                    let _ = app.emit("devices-changed", json!({"from": name, "added": added, "updated": updated}));
                }
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    let mut g = sessions().lock().unwrap();
    if g.get(&token).map(|s| Arc::ptr_eq(s, &sess)).unwrap_or(false) {
        g.remove(&token);
        drop(g);
        let _ = app.emit("phone-session", json!({"token": token, "up": false, "name": name}));
    }
}

/// Forgets a phone's live session (it was unpaired).
pub fn drop_session(token: &str) {
    sessions().lock().unwrap().remove(token);
}

/// Tells a connected phone it was unpaired, then drops its session.
pub async fn tell_unpair(token: &str) {
    let s = sessions().lock().unwrap().get(token).cloned();
    if let Some(s) = s {
        let mut tx = s.tx.lock().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), tx.send(&Msg::Req { id: 0, method: "unpair".into(), params: Value::Null })).await;
    }
    drop_session(token);
}

/// Which phones are connected right now, with what they last reported.
#[tauri::command]
pub fn phone_sessions() -> Vec<Value> {
    sessions().lock().unwrap().iter().map(|(t, s)| json!({"token": t, "info": s.info.lock().unwrap().clone()})).collect()
}

/// Presses something on a connected phone: media {cmd}, vol {dir|level}, find {on}.
#[tauri::command]
pub async fn phone_send(token: String, method: String, params: Option<Value>) -> Result<(), String> {
    let s = sessions().lock().unwrap().get(&token).cloned().ok_or("That phone is not connected right now. Open Fleet on it once and keep it on the same Wi-Fi.")?;
    let mut tx = s.tx.lock().await;
    tx.send(&Msg::Req { id: 0, method, params: params.unwrap_or(Value::Null) }).await.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- phone side

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: std::sync::LazyLock<Notify> = std::sync::LazyLock::new(Notify::new);

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// What flows between the Android service and the computer link.
struct Bridge {
    events: broadcast::Sender<(String, Value)>,
    last: Mutex<HashMap<String, Value>>,
    cmd_tx: mpsc::UnboundedSender<String>,
    cmd_rx: AMutex<mpsc::UnboundedReceiver<String>>,
}

fn bridge() -> &'static Bridge {
    static B: OnceLock<Bridge> = OnceLock::new();
    B.get_or_init(|| {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        Bridge { events: broadcast::channel(64).0, last: Mutex::new(HashMap::new()), cmd_tx, cmd_rx: AMutex::new(cmd_rx) }
    })
}

/// Keeps this phone connected to the computer it is paired with (reconnecting as needed) until `phone_link_stop`.
/// Safe to call again: it does nothing if the link is already being kept.
#[tauri::command]
pub async fn phone_link_run(app: AppHandle, sh: State<'_, Link>, dir: Option<String>) -> Result<(), String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let _g = Guard;
    let sh = sh.inner().clone();
    let cancelled = CANCEL.notified();
    tokio::pin!(cancelled);
    cancelled.as_mut().enable();
    tokio::select! {
        r = link_inner(sh, dir.map(std::path::PathBuf::from), Some(app)) => r,
        _ = &mut cancelled => Ok(()),
    }
}

static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Sends the phone's computers to the paired computer so it can control them too.
#[tauri::command]
pub fn phone_sync_devices(devices: Value) -> Result<(), String> {
    if !CONNECTED.load(Ordering::SeqCst) {
        return Err("This phone is not connected to your computer right now. Open Fleet on the computer, on the same Wi-Fi, and try again.".into());
    }
    let _ = bridge().events.send(("sync".into(), json!({ "devices": devices })));
    Ok(())
}

#[tauri::command]
pub fn phone_link_up() -> bool {
    CONNECTED.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn phone_link_stop() {
    CANCEL.notify_waiters();
}

struct Down;
impl Drop for Down {
    fn drop(&mut self) {
        CONNECTED.store(false, Ordering::SeqCst);
    }
}

struct Abort(tokio::task::JoinHandle<()>);
impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn link_inner(sh: Link, dir: Option<std::path::PathBuf>, app: Option<AppHandle>) -> Result<(), String> {
    let desk = crate::link::read_desk(&sh).ok_or("This phone is not paired with a computer")?;
    let key = key_from_string(&desk.key).ok_or("Pair this phone with the computer again (it needs a new key)")?;
    // the Android service reads the token from its own files folder, so the phone tells us exactly where that is
    let tokdir = dir.unwrap_or_else(|| sh.dir.clone());
    let token = uuid::Uuid::new_v4().simple().to_string();
    crate::link::write_private(&tokdir.join("share.token"), &token).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(LOOPBACK).await.map_err(|e| format!("Could not prepare the phone link: {e}"))?;
    let _k = Abort(tokio::spawn(android_side(listener, token)));

    let mut order = vec![desk.host.clone()];
    for h in &desk.hosts {
        if !order.contains(h) {
            order.push(h.clone());
        }
    }
    loop {
        if let Ok(true) = to_computer(&order, &key).await {
            // the computer unpaired this phone: forget it here too
            let name = desk.name.clone();
            crate::link::clear_desktop(&sh);
            let _ = std::fs::remove_file(tokdir.join("share.token"));
            if let Some(a) = &app {
                let _ = a.emit("unpaired", json!({ "name": name }));
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(6)).await;
    }
}

/// Ok(true) when the computer said this phone was unpaired.
async fn to_computer(order: &[String], key: &fleet_proto::Key) -> Result<bool, String> {
    let mut stream = None;
    for h in order {
        if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect((h.as_str(), SESSION_PORT))).await {
            stream = Some(s);
            break;
        }
    }
    let mut stream = stream.ok_or("Could not reach the computer")?;
    let _ = stream.set_nodelay(true);
    stream.write_all(phone_id(key).as_bytes()).await.map_err(|e| e.to_string())?;
    let (mut tx, mut rx) = connect_stream(stream, key, Duration::from_secs(8)).await.map_err(|_| "The computer did not accept this phone".to_string())?;
    let b = bridge();
    let mut ev = b.events.subscribe();
    CONNECTED.store(true, Ordering::SeqCst);
    let _up = Down;
    // tell the computer what we already know
    let known: Vec<(String, Value)> = b.last.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (n, d) in known {
        tx.send(&Msg::Event { name: n, data: d }).await.map_err(|e| e.to_string())?;
    }
    // a ping every few seconds keeps the link alive even when Android has paused the background service; the
    // computer answers each one, so silence from it means the link is gone (Wi-Fi dropped, computer asleep)
    let mut beat = tokio::time::interval(Duration::from_secs(5));
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = tokio::time::Instant::now();
    loop {
        tokio::select! {
            e = ev.recv() => match e {
                Ok((n, d)) => tx.send(&Msg::Event { name: n, data: d }).await.map_err(|e| e.to_string())?,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return Ok(false),
            },
            m = rx.recv() => {
                heard = tokio::time::Instant::now();
                match m {
                    Ok(Msg::Req { method, .. }) if method == "unpair" => return Ok(true),
                    Ok(Msg::Req { method, params, .. }) => { let _ = b.cmd_tx.send(json!({"m": method, "p": params}).to_string()); }
                    Ok(_) => {}
                    Err(_) => return Ok(false),
                }
            },
            _ = beat.tick() => {
                if heard.elapsed() > Duration::from_secs(25) {
                    return Ok(false);
                }
                tx.send(&Msg::Event { name: "ping".into(), data: Value::Null }).await.map_err(|e| e.to_string())?;
            }
        }
    }
}

/// The Android background service connects here; its messages go to the computer and the computer's requests go to it.
async fn android_side(listener: TcpListener, token: String) {
    loop {
        let Ok((sock, _)) = listener.accept().await else { continue };
        let (mut kr, mut kw) = tokio::io::split(sock);
        let mut line = vec![0u8; token.len()];
        if tokio::time::timeout(Duration::from_secs(5), kr.read_exact(&mut line)).await.map(|r| r.is_err()).unwrap_or(true) || line != token.as_bytes() {
            continue; // not our own service
        }
        let b = bridge();
        let mut reader = tokio::spawn(async move {
            loop {
                let mut head = [0u8; 5];
                if kr.read_exact(&mut head).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
                if len > 1 << 20 {
                    break;
                }
                let mut p = vec![0u8; len];
                if kr.read_exact(&mut p).await.is_err() {
                    break;
                }
                if head[0] == 2 {
                    if let Ok(v) = serde_json::from_slice::<Value>(&p) {
                        let n = v["n"].as_str().unwrap_or("").to_string();
                        let d = v["d"].clone();
                        if n == "ping" {
                            continue; // the link keeps its own heartbeat
                        }
                        if n == "state" {
                            b.last.lock().unwrap().insert(n.clone(), d.clone());
                        }
                        let _ = b.events.send((n, d));
                    }
                }
            }
        });
        let mut rx = b.cmd_rx.lock().await;
        loop {
            tokio::select! {
                c = rx.recv() => {
                    let Some(c) = c else { return };
                    let mut buf = (c.len() as u32).to_be_bytes().to_vec();
                    buf.extend_from_slice(c.as_bytes());
                    if kw.write_all(&buf).await.is_err() { break; }
                }
                _ = &mut reader => break,
            }
        }
        reader.abort();
        b.last.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake computer and a fake Android service talk through the real phone-side bridge.
    #[tokio::test]
    async fn phone_link_round_trip() {
        let dir = std::env::temp_dir().join(format!("fleet-link-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let key: fleet_proto::Key = [7u8; 32];
        std::fs::write(
            dir.join("desktop.json"),
            json!({"name": "pc", "host": "127.0.0.1", "hosts": [], "port": 47800, "token": "t", "key": fleet_proto::key_to_string(&key)}).to_string(),
        )
        .unwrap();
        let sh: Link = Arc::new(crate::link::Shared::new(dir.clone()));

        // the fake computer
        let l = TcpListener::bind(("127.0.0.1", SESSION_PORT)).await.unwrap();
        let computer = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut id = [0u8; 16];
            s.read_exact(&mut id).await.unwrap();
            assert_eq!(String::from_utf8_lossy(&id), phone_id(&key));
            let (mut tx, mut rx) = accept_stream(s, &key, Duration::from_secs(5)).await.unwrap();
            let mut got_state = None;
            for _ in 0..20 {
                if let Ok(Msg::Event { name, data }) = rx.recv().await {
                    if name == "state" {
                        got_state = Some(data);
                        break;
                    }
                }
            }
            tx.send(&Msg::Req { id: 0, method: "media".into(), params: json!({"cmd": "next"}) }).await.unwrap();
            let mut got_sync = None;
            for _ in 0..20 {
                if let Ok(Msg::Event { name, data }) = rx.recv().await {
                    if name == "sync" {
                        got_sync = Some(data);
                        break;
                    }
                }
            }
            // unpairing from the computer reaches the phone
            tx.send(&Msg::Req { id: 0, method: "unpair".into(), params: Value::Null }).await.unwrap();
            (got_state, got_sync)
        });

        let run = tokio::spawn(link_inner(sh, Some(dir.clone()), None));

        // the fake Android service: wait for the token, connect, report state, expect the command
        let tok = loop {
            if let Ok(t) = std::fs::read_to_string(dir.join("share.token")) {
                if !t.is_empty() {
                    break t;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let mut k = loop {
            if let Ok(s) = TcpStream::connect(LOOPBACK).await {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        k.write_all(tok.as_bytes()).await.unwrap();
        let body = json!({"n": "state", "d": {"battery": 55, "model": "Test"}}).to_string();
        let mut f = vec![2u8];
        f.extend_from_slice(&(body.len() as u32).to_be_bytes());
        f.extend_from_slice(body.as_bytes());
        k.write_all(&f).await.unwrap();

        let mut len = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), k.read_exact(&mut len)).await.expect("command arrives").unwrap();
        let mut cmd = vec![0u8; u32::from_be_bytes(len) as usize];
        k.read_exact(&mut cmd).await.unwrap();
        let cmd: Value = serde_json::from_slice(&cmd).unwrap();
        assert_eq!(cmd["m"], "media");
        assert_eq!(cmd["p"]["cmd"], "next");

        for _ in 0..50 {
            if CONNECTED.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        phone_sync_devices(json!([{"name": "Other", "host": "10.0.0.9"}])).unwrap();
        let (state, sync) = tokio::time::timeout(Duration::from_secs(5), computer).await.expect("computer finished").unwrap();
        assert_eq!(state.unwrap()["battery"], 55);
        assert_eq!(sync.unwrap()["devices"][0]["host"], "10.0.0.9");
        // the phone forgets the computer and stops
        tokio::time::timeout(Duration::from_secs(5), run).await.expect("link ends after unpair").unwrap().unwrap();
        assert!(!dir.join("desktop.json").exists(), "pairing removed on the phone");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
