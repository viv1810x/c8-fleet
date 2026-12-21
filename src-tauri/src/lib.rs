use base64::{engine::general_purpose::STANDARD as B64, Engine};
use russh::client::{self, Handler};
use russh::keys::{self, ssh_key, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::ChannelMsg;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::UdpSocket,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio::{net::TcpStream, sync::mpsc};

mod agent;
mod share;
mod link;

// ---------- devices ----------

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

struct AppState {
    file: PathBuf,
    lock: Mutex<()>,
    sessions: Mutex<HashMap<String, mpsc::UnboundedSender<Cmd>>>,
}

impl AppState {
    fn read(&self) -> Vec<Device> {
        std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn write(&self, list: &[Device]) -> Result<(), String> {
        let s = serde_json::to_string(list).map_err(|e| e.to_string())?;
        // the list can hold passwords and keys: only this user may read it
        link::write_private(&self.file, &s).map_err(|e| e.to_string())
    }
}

/// Computers a paired phone sent over the encrypted link: add the new ones, and fill in remote-control details on ones
/// already here. Never touches passwords. Returns (added, updated).
pub fn merge_devices(app: &AppHandle, incoming: Vec<serde_json::Value>) -> (usize, usize) {
    let st = app.state::<AppState>();
    let _g = st.lock.lock().unwrap();
    let mut list = st.read();
    let (added, updated) = merge_into(&mut list, incoming, &link::local_ips());
    if added + updated > 0 {
        let _ = st.write(&list);
    }
    (added, updated)
}

/// The merging itself: `mine` are this computer's own addresses (it does not list itself).
fn merge_into(list: &mut Vec<Device>, incoming: Vec<serde_json::Value>, mine: &[String]) -> (usize, usize) {
    let norm = |h: &str| h.trim().to_lowercase();
    let (mut added, mut updated) = (0, 0);
    for mut v in incoming {
        if let Some(o) = v.as_object_mut() {
            // (the last two name machines by the phone's own numbering, which means nothing here)
            for k in ["pass", "key", "hostKey", "id", "via", "camVia"] {
                o.remove(k);
            }
        }
        let Ok(mut d) = serde_json::from_value::<Device>(v) else { continue };
        if d.host.trim().is_empty() {
            continue;
        }
        if !d.printer.is_empty() {
            // a printer: the same one is the same kind at the same address
            match list.iter_mut().find(|x| x.printer == d.printer && norm(&x.host) == norm(&d.host)) {
                Some(x) => {
                    if x.printer_key.is_empty() && !d.printer_key.is_empty() {
                        x.printer_key = d.printer_key;
                        updated += 1;
                    }
                }
                None => {
                    d.id = uuid::Uuid::new_v4().to_string();
                    list.push(d);
                    added += 1;
                }
            }
            continue;
        }
        if mine.iter().any(|ip| norm(ip) == norm(&d.host)) || norm(&d.host) == "localhost" || d.host.starts_with("127.") {
            continue; // this computer itself
        }
        if d.ssh_port == 0 {
            d.ssh_port = 22;
        }
        let same = list.iter_mut().find(|x| x.printer.is_empty() && ((norm(&x.host) == norm(&d.host) && x.ssh_port == d.ssh_port) || (!d.agent_key.is_empty() && x.agent_key == d.agent_key)));
        match same {
            Some(x) => {
                let mut ch = false;
                if !d.agent_key.is_empty() && (x.agent_key != d.agent_key || x.agent_port != d.agent_port) {
                    x.agent_key = d.agent_key;
                    x.agent_port = d.agent_port;
                    ch = true;
                }
                for (dst, src) in [(&mut x.ts_host, d.ts_host), (&mut x.mac, d.mac)] {
                    if dst.is_empty() && !src.is_empty() {
                        *dst = src;
                        ch = true;
                    }
                }
                if ch {
                    updated += 1;
                }
            }
            None => {
                d.id = uuid::Uuid::new_v4().to_string();
                list.push(d);
                added += 1;
            }
        }
    }
    (added, updated)
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn printers_and_computers_from_a_phone() {
        let mut list: Vec<Device> = Vec::new();
        let mine = vec!["192.168.1.10".to_string()];
        let phone = vec![
            json!({"id": "p1", "name": "Workshop PC", "host": "192.168.1.20", "kind": "Linux", "group": "pc", "agentKey": "k1", "agentPort": 47801}),
            json!({"id": "p2", "name": "Garage printer", "host": "192.168.1.50", "kind": "Printer", "group": "printer", "printer": "moonraker", "via": "p1", "camVia": "p1", "cam": "/dev/video0"}),
            json!({"id": "p3", "name": "Desk printer", "host": "192.168.1.51", "kind": "Printer", "group": "printer", "printer": "octoprint", "printerPort": 5000}),
            json!({"id": "p4", "name": "This computer", "host": "192.168.1.10", "kind": "Linux", "group": "pc"}),
        ];
        assert_eq!(merge_into(&mut list, phone.clone(), &mine), (3, 0), "one computer and two printers are new; this computer is not listed");
        let garage = list.iter().find(|d| d.name == "Garage printer").unwrap();
        assert_eq!((garage.printer.as_str(), garage.group.as_str(), garage.cam.as_str()), ("moonraker", "printer", "/dev/video0"));
        assert!(garage.via.is_empty() && garage.cam_via.is_empty(), "the phone's own numbering of machines means nothing here");
        assert!(list.iter().all(|d| !d.id.is_empty() && !d.id.starts_with('p')), "everything gets an id of its own");

        // the same list again changes nothing
        assert_eq!(merge_into(&mut list, phone, &mine), (0, 0));
        assert_eq!(list.len(), 3);

        // a key the phone has and this computer lacks is filled in; an existing one is left alone
        let with_key = vec![json!({"name": "Desk printer", "host": "192.168.1.51", "printer": "octoprint", "printerKey": "abc"})];
        assert_eq!(merge_into(&mut list, with_key, &mine), (0, 1));
        let other_key = vec![json!({"name": "Desk printer", "host": "192.168.1.51", "printer": "octoprint", "printerKey": "zzz"})];
        assert_eq!(merge_into(&mut list, other_key, &mine), (0, 0));
        assert_eq!(list.iter().find(|d| d.name == "Desk printer").unwrap().printer_key, "abc");

        // a printer and a computer at the same address are two things; another kind of printer there is new too
        let same_host = vec![
            json!({"name": "Pi", "host": "192.168.1.51", "kind": "Linux", "group": "server", "sshPort": 22}),
            json!({"name": "Desk printer with Klipper", "host": "192.168.1.51", "printer": "moonraker"}),
        ];
        assert_eq!(merge_into(&mut list, same_host, &mine), (2, 0));
        assert_eq!(list.len(), 5);
        // and a printer is never taken for a computer with the same agent key or address
        let pc_again = vec![json!({"name": "Workshop PC", "host": "192.168.1.20", "agentKey": "k1", "agentPort": 47801, "mac": "aa:bb:cc:dd:ee:ff"})];
        assert_eq!(merge_into(&mut list, pc_again, &mine), (0, 1));
        assert_eq!(list.iter().filter(|d| d.name == "Workshop PC").count(), 1);
    }
}

#[tauri::command]
fn list_devices(st: State<AppState>) -> Vec<Device> {
    let _g = st.lock.lock().unwrap();
    st.read()
}

#[tauri::command]
fn save_device(st: State<AppState>, mut device: Device) -> Result<(), String> {
    let _g = st.lock.lock().unwrap();
    let mut list = st.read();
    if device.id.is_empty() {
        device.id = uuid::Uuid::new_v4().to_string();
    }
    if device.ssh_port == 0 {
        device.ssh_port = 22;
    }
    match list.iter_mut().find(|d| d.id == device.id) {
        Some(old) => {
            // changing the address means the old host key no longer applies
            if old.host != device.host || old.ssh_port != device.ssh_port {
                device.host_key.clear();
            } else {
                device.host_key = old.host_key.clone();
            }
            *old = device;
        }
        None => list.push(device),
    }
    st.write(&list)
}

#[tauri::command]
fn forget_host_key(st: State<AppState>, id: String) -> Result<(), String> {
    let _g = st.lock.lock().unwrap();
    let mut list = st.read();
    if let Some(d) = list.iter_mut().find(|d| d.id == id) {
        d.host_key.clear();
    }
    st.write(&list)
}

#[tauri::command]
fn delete_device(st: State<AppState>, id: String) -> Result<(), String> {
    let _g = st.lock.lock().unwrap();
    let mut list = st.read();
    list.retain(|d| d.id != id);
    st.write(&list)
}

/// Everything about 3D printers goes through here: `cfg` is the printer's entry in the list, `method` what is
/// wanted (status, files, start, view, snap, ...). The work is in the fleet-printers crate, shared with Fleet Web
/// and the agent.
#[tauri::command]
async fn printer_call(cfg: serde_json::Value, method: String, params: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let params = params.unwrap_or(serde_json::Value::Null);
    tauri::async_runtime::spawn_blocking(move || fleet_printers::call(&cfg, &method, &params)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn check_port(host: String, port: u16) -> bool {
    let fut = TcpStream::connect((host.as_str(), port));
    matches!(tokio::time::timeout(Duration::from_millis(2000), fut).await, Ok(Ok(_)))
}

#[tauri::command]
fn wake(mac: String) -> Result<(), String> {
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
    let s = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    s.set_broadcast(true).map_err(|e| e.to_string())?;
    for port in [9u16, 7] {
        s.send_to(&pkt, ("255.255.255.255", port)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

// ---------- ssh ----------

enum Cmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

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

#[derive(Serialize, Clone)]
struct Ev {
    kind: &'static str,
    data: String,
}

fn emit(app: &AppHandle, sid: &str, kind: &'static str, data: String) {
    let _ = app.emit(&format!("ssh-{sid}"), Ev { kind, data });
}

async fn run_ssh(
    app: AppHandle,
    sid: String,
    dev: Device,
    cols: u32,
    rows: u32,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
) -> Result<(), String> {
    let seen = Arc::new(Mutex::new(String::new()));
    let mismatch = Arc::new(Mutex::new(false));
    let handler = Client { known: dev.host_key.clone(), seen: seen.clone(), mismatch: mismatch.clone() };
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(20)),
        ..Default::default()
    });
    let port = if dev.ssh_port == 0 { 22 } else { dev.ssh_port };
    // Straight to the machine when it is reachable. If not, and it runs Fleet Agent, through the agent's
    // encrypted link (home network or Tailscale, whichever works).
    let has_agent = !dev.agent_key.is_empty();
    let connect = async {
        let wait = Duration::from_millis(if has_agent { 2500 } else { 10_000 });
        match tokio::time::timeout(wait, tokio::net::TcpStream::connect((dev.host.as_str(), port))).await {
            Ok(Ok(sock)) => {
                let _ = sock.set_nodelay(true);
                return client::connect_stream(config.clone(), sock, handler).await.map_err(|e| e.to_string());
            }
            Ok(Err(e)) if !has_agent => return Err(format!("CONNECT:{e}")),
            Err(_) if !has_agent => return Err("TIMEOUT".to_string()),
            _ => {}
        }
        emit(&app, &sid, "info", "Connecting through Fleet Agent…".to_string());
        let s = agent::open_stream(&app, &dev.id, port).await.map_err(|e| format!("CONNECT:{}", e.trim_start_matches("AGENT:")))?;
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

    // trust on first use
    if dev.host_key.is_empty() {
        let fp = seen.lock().unwrap().clone();
        let st = app.state::<AppState>();
        let _g = st.lock.lock().unwrap();
        let mut list = st.read();
        if let Some(d) = list.iter_mut().find(|d| d.id == dev.id) {
            d.host_key = fp.clone();
            let _ = st.write(&list);
        }
        drop(_g);
        emit(&app, &sid, "info", format!("Trusted new host key {fp}"));
    }

    let mut authed = false;
    if !dev.key.trim().is_empty() {
        let pass = if dev.pass.is_empty() { None } else { Some(dev.pass.as_str()) };
        let key = keys::decode_secret_key(&dev.key, pass).map_err(|e| format!("Bad private key: {e}"))?;
        let hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();
        let r = session
            .authenticate_publickey(&dev.user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await
            .map_err(|e| e.to_string())?;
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
                Some(ChannelMsg::Data { data }) => emit(&app, &sid, "data", B64.encode(&data[..])),
                Some(ChannelMsg::ExtendedData { data, .. }) => emit(&app, &sid, "data", B64.encode(&data[..])),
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

#[tauri::command]
fn ssh_open(app: AppHandle, st: State<AppState>, id: String, cols: u32, rows: u32, pass: Option<String>) -> Result<String, String> {
    let mut dev = {
        let _g = st.lock.lock().unwrap();
        st.read().into_iter().find(|d| d.id == id).ok_or("Unknown device")?
    };
    if let Some(p) = pass.filter(|p| !p.is_empty()) {
        dev.pass = p; // typed at connect time, not stored here
    }
    let sid = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::unbounded_channel();
    st.sessions.lock().unwrap().insert(sid.clone(), tx);
    let (app2, sid2) = (app.clone(), sid.clone());
    tauri::async_runtime::spawn(async move {
        let res = run_ssh(app2.clone(), sid2.clone(), dev, cols, rows, rx).await;
        app2.state::<AppState>().sessions.lock().unwrap().remove(&sid2);
        match res {
            Ok(()) => emit(&app2, &sid2, "close", String::new()),
            Err(e) => emit(&app2, &sid2, "error", e),
        }
    });
    Ok(sid)
}

fn send(st: &State<AppState>, sid: &str, c: Cmd) {
    if let Some(tx) = st.sessions.lock().unwrap().get(sid) {
        let _ = tx.send(c);
    }
}

#[tauri::command]
fn ssh_input(st: State<AppState>, sid: String, data: String) {
    send(&st, &sid, Cmd::Data(data.into_bytes()));
}

#[tauri::command]
fn ssh_resize(st: State<AppState>, sid: String, cols: u32, rows: u32) {
    send(&st, &sid, Cmd::Resize(cols, rows));
}

#[tauri::command]
fn ssh_close(st: State<AppState>, sid: String) {
    send(&st, &sid, Cmd::Close);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let b = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let b = b.plugin(tauri_plugin_barcode_scanner::init());
    b
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            }
            // files on their way to a printer wait here (an Android app has no other folder it may write to)
            fleet_printers::set_dir(app.path().app_cache_dir().unwrap_or_else(|_| dir.clone()).join("printers"));
            let shared: link::Link = Arc::new(link::Shared::new(dir.clone()));
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                let s2 = shared.clone();
                std::thread::spawn(move || link::serve(s2));
                share::start(app.handle().clone(), shared.clone());
            }
            app.manage(shared);
            app.manage(agent::Agents::default());
            app.manage(AppState {
                file: dir.join("devices.json"),
                lock: Mutex::new(()),
                sessions: Mutex::new(HashMap::new()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_devices, save_device, delete_device, forget_host_key, agent::agent_call, agent::agent_sink, agent::agent_close, agent::agent_send, agent::agent_send_all, agent::save_chunk, agent::agent_route, agent::agent_ping, check_port, printer_call, wake, open_url,
            ssh_open, ssh_input, ssh_resize, ssh_close,
            link::is_desktop, link::pairing_info, link::new_code, link::forget_phone, link::send_to_phone,
            link::this_computer, link::pair_with, share::phone_sessions, share::phone_send, share::phone_link_run, share::phone_link_stop, share::phone_sync_devices, share::phone_link_up, link::desktop_link, link::unpair_desktop, link::inbox_poll, link::desktop_devices
        ])
        .run(tauri::generate_context!())
        .expect("error while running Fleet");
}
