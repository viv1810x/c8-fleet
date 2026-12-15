//! Pairing between the phone app and the desktop app, plus desktop-only phone control (adb + scrcpy).
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::State;

pub const PORT: u16 = 47800;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Phone {
    pub token: String,
    pub name: String,
    pub ip: String,
    pub adb: String, // adb serial, ip:port (older versions; screen sharing no longer needs it)
    pub key: String, // encryption key for this phone's screen-sharing link
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Desktop {
    pub name: String,
    pub host: String,
    pub hosts: Vec<String>, // every address the computer showed (LAN, Tailscale…), tried in order
    pub port: u16,
    pub token: String,
    pub key: String, // encryption key for the screen-sharing link, given when pairing
}

pub struct Shared {
    pub dir: PathBuf,
    pub code: Mutex<(String, u32)>, // code, failed attempts
    pub phones: Mutex<Vec<Phone>>,
    pub queue: Mutex<HashMap<String, Vec<String>>>,
}

pub type Link = Arc<Shared>;

fn rand_code() -> String {
    let b = uuid::Uuid::new_v4();
    let n = u32::from_le_bytes([b.as_bytes()[0], b.as_bytes()[1], b.as_bytes()[2], b.as_bytes()[3]]) % 1_000_000;
    format!("{n:06}")
}
fn rand_token() -> String {
    uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string()
}

impl Shared {
    pub fn new(dir: PathBuf) -> Shared {
        let phones = std::fs::read_to_string(dir.join("phones.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Shared { dir, code: Mutex::new((rand_code(), 0)), phones: Mutex::new(phones), queue: Mutex::new(HashMap::new()) }
    }
    fn save_phones(&self) {
        let p = self.phones.lock().unwrap();
        let _ = std::fs::write(self.dir.join("phones.json"), serde_json::to_string(&*p).unwrap_or_default());
    }
    fn devices_public(&self) -> Value {
        let list: Vec<Value> = std::fs::read_to_string(self.dir.join("devices.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // never send passwords, keys or host keys of the other machines over the link
        let mut out: Vec<Value> = list
            .into_iter()
            .map(|mut d| {
                if let Some(o) = d.as_object_mut() {
                    for k in ["pass", "key", "hostKey", "agentKey"] {
                        o.remove(k);
                    }
                }
                d
            })
            .collect();
        // this computer itself is the exception: the phone is paired (with a code from this screen), so it gets what the QR code holds
        if let Some(me) = this_link().and_then(|l| link_device(&l)) {
            out.insert(0, me);
        }
        Value::Array(out)
    }
}

// ---------- desktop: the little server the phone talks to ----------

fn bearer(req: &tiny_http::Request) -> String {
    req.headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .map(|h| h.value.as_str().trim_start_matches("Bearer ").to_string())
        .unwrap_or_default()
}

fn reply(req: tiny_http::Request, status: u16, body: Value) {
    let r = tiny_http::Response::from_string(body.to_string())
        .with_status_code(status)
        .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap());
    let _ = req.respond(r);
}

pub fn serve(sh: Link) {
    let server = match tiny_http::Server::http(("0.0.0.0", PORT)) {
        Ok(s) => s,
        Err(_) => return, // port busy: pairing just won't be available
    };
    for mut req in server.incoming_requests() {
        let url = req.url().to_string();
        let path = url.split('?').next().unwrap_or("").to_string();
        let query = url.split_once('?').map(|x| x.1.to_string()).unwrap_or_default();
        let method = req.method().as_str().to_string();
        let mut body = String::new();
        let _ = std::io::Read::read_to_string(&mut req.as_reader(), &mut body);
        let j: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

        if method == "POST" && path == "/pair" {
            let mut c = sh.code.lock().unwrap();
            let given = j["code"].as_str().unwrap_or("");
            if c.1 >= 5 {
                *c = (rand_code(), 0); // too many wrong guesses: the code on screen changes
                drop(c);
                reply(req, 429, json!({"error": "Too many tries. A new code is on the computer."}));
            } else if given.is_empty() || given != c.0 {
                c.1 += 1;
                drop(c);
                reply(req, 403, json!({"error": "Wrong code"}));
            } else {
                *c = (rand_code(), 0); // single use
                drop(c);
                let mut kb = [0u8; 32];
                kb[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
                kb[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
                let pkey = fleet_proto::key_to_string(&kb);
                let mut pname: String = j["name"].as_str().unwrap_or("Phone").chars().take(40).collect();
                if pname.trim().is_empty() {
                    pname = "Phone".into();
                }
                let phone = Phone { token: rand_token(), name: pname, ip: j["ip"].as_str().unwrap_or("").to_string(), adb: String::new(), key: pkey.clone() };
                let token = phone.token.clone();
                sh.phones.lock().unwrap().push(phone);
                sh.save_phones();
                let name = std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| std::env::var("HOSTNAME").unwrap_or_else(|_| "Computer".into()));
                reply(req, 200, json!({"token": token, "name": name, "key": pkey}));
            }
            continue;
        }

        let tok = bearer(&req);
        let known = sh.phones.lock().unwrap().iter().any(|p| p.token == tok);
        if !known {
            reply(req, 401, json!({"error": "Not paired"}));
            continue;
        }
        if let Some(ip) = query.split('&').find_map(|kv| kv.strip_prefix("ip=")) {
            let mut ph = sh.phones.lock().unwrap();
            if let Some(p) = ph.iter_mut().find(|p| p.token == tok) {
                if p.ip != ip {
                    p.ip = ip.to_string();
                    drop(ph);
                    sh.save_phones();
                }
            }
        }
        match (method.as_str(), path.as_str()) {
            ("GET", "/devices") => reply(req, 200, sh.devices_public()),
            ("POST", "/notify") => {
                let app = j["app"].as_str().unwrap_or("Phone");
                let title = j["title"].as_str().unwrap_or("");
                let text: String = j["text"].as_str().unwrap_or("").chars().take(400).collect();
                let head: String = format!("{app}: {title}").chars().take(120).collect();
                let _ = Command::new("notify-send").args(["-a", "Fleet", "-i", "phone", "--", &head, &text]).spawn();
                reply(req, 200, json!({"ok": true}));
            }
            ("GET", "/inbox") => {
                seen_map().lock().unwrap().insert(tok.clone(), std::time::Instant::now());
                let msgs = sh.queue.lock().unwrap().remove(&tok).unwrap_or_default();
                reply(req, 200, json!(msgs));
            }
            _ => reply(req, 404, json!({"error": "?"})),
        }
    }
}

fn seen_map() -> &'static Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static M: std::sync::OnceLock<Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// Seconds since this phone last checked in with the computer (it does so every few seconds while Fleet is open on it).
pub fn seen_secs(tok: &str) -> Option<u64> {
    seen_map().lock().unwrap().get(tok).map(|t| t.elapsed().as_secs())
}

fn local_ips() -> Vec<String> {
    let out = Command::new("ip").args(["-4", "-o", "addr", "show"]).output();
    let mut v = vec![];
    if let Ok(o) = out {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Some(a) = line.split_whitespace().skip_while(|w| *w != "inet").nth(1) {
                let ip = a.split('/').next().unwrap_or("");
                if !ip.starts_with("127.") && !ip.is_empty() {
                    v.push(ip.to_string());
                }
            }
        }
    }
    v
}


// ---------- this computer: the details the phone needs to add it ----------

fn agent_candidates() -> Vec<String> {
    let mut v = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        v.push(d.join("fleet-agent").to_string_lossy().to_string());
    }
    if let Some(h) = std::env::var_os("HOME") {
        v.push(PathBuf::from(h).join(".local/bin/fleet-agent").to_string_lossy().to_string());
    }
    v.push("fleet-agent".to_string());
    v
}

/// The same link `fleet-qr` shows (address, SSH details, agent key, tunnel and relay), from the installed Fleet Agent.
fn this_link() -> Option<String> {
    for c in agent_candidates() {
        if let Ok(o) = Command::new(&c).args(["qr", "--link"]).output() {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if o.status.success() && s.starts_with("fleet://add") {
                return Some(s);
            }
        }
    }
    None
}

fn pdec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn link_device(link: &str) -> Option<Value> {
    let q = link.split_once('?')?.1;
    let mut m: HashMap<&str, String> = HashMap::new();
    for kv in q.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            m.insert(k, pdec(v));
        }
    }
    let g = |k: &str| m.get(k).cloned().unwrap_or_default();
    Some(json!({
        "name": g("n"), "host": g("h"), "kind": if g("k").is_empty() { "Linux".to_string() } else { g("k") },
        "group": if g("g") == "server" { "server" } else { "pc" },
        "ssh": g("s") != "0", "sshPort": g("p").parse::<u16>().unwrap_or(22), "user": g("u"), "mac": g("m"),
        "agentPort": g("ap").parse::<u16>().unwrap_or(0), "agentKey": g("ak"), "agentHost": g("th"), "agentRelay": g("rl"), "tsHost": g("ts"),
        "self": true
    }))
}

/// One QR code for the computer: adds this computer on the phone AND pairs the phone with this app.
#[tauri::command]
pub async fn this_computer(sh: State<'_, Link>) -> Result<Value, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let code = sh.code.lock().unwrap().0.clone();
        let ips = local_ips();
        let base = this_link();
        let agent = base.is_some();
        let payload = match base {
            Some(l) => format!("{l}&pr={}&pp={}&pc={}", ips.join(","), PORT, code),
            None => format!("fleet://pair?h={}&p={}&c={}", ips.join(","), PORT, code),
        };
        let qr = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::L)
            .map(|q| q.render::<qrcode::render::svg::Color>().min_dimensions(260, 260).quiet_zone(true).build())
            .unwrap_or_default();
        let name = std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "This computer".into());
        Ok(json!({ "qr": qr, "agent": agent, "name": name, "code": code, "ips": ips }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- desktop commands ----------

#[tauri::command]
pub fn is_desktop() -> bool {
    !cfg!(any(target_os = "android", target_os = "ios"))
}

#[tauri::command]
pub fn pairing_info(sh: State<Link>) -> Value {
    let code = sh.code.lock().unwrap().0.clone();
    let ips = local_ips();
    let payload = format!("fleet://pair?h={}&p={}&c={}", ips.join(","), PORT, code);
    let qr = qrcode::QrCode::new(payload.as_bytes())
        .map(|q| q.render::<qrcode::render::svg::Color>().min_dimensions(220, 220).quiet_zone(true).build())
        .unwrap_or_default();
    json!({
        "code": code,
        "port": PORT,
        "qr": qr,
        "ips": ips,
        "phones": *sh.phones.lock().unwrap(),
    })
}

#[tauri::command]
pub fn new_code(sh: State<Link>) {
    *sh.code.lock().unwrap() = (rand_code(), 0);
}

#[tauri::command]
pub fn forget_phone(sh: State<Link>, token: String) {
    sh.phones.lock().unwrap().retain(|p| p.token != token);
    sh.queue.lock().unwrap().remove(&token);
    sh.save_phones();
}

#[tauri::command]
pub fn send_to_phone(sh: State<Link>, token: String, text: String) {
    sh.queue.lock().unwrap().entry(token).or_default().push(text);
}

#[tauri::command]
pub fn set_phone_adb(sh: State<Link>, token: String, serial: String) {
    if let Some(p) = sh.phones.lock().unwrap().iter_mut().find(|p| p.token == token) {
        p.adb = serial;
    }
    sh.save_phones();
}

fn adb_bin() -> String {
    crate::phone::adb_path() // the system adb server if there is one, and never kill-server
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let o = cmd.output().map_err(|e| format!("Could not run it: {e}"))?;
    let mut s = String::from_utf8_lossy(&o.stdout).to_string();
    s.push_str(&String::from_utf8_lossy(&o.stderr));
    Ok(s.trim().to_string())
}

fn valid_hostport(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || ".:-_".contains(c))
}

#[tauri::command]
pub async fn adb_setup(host: String, pair_port: String, code: String, connect_port: String) -> Result<String, String> {
    let (hp, cp) = (format!("{host}:{pair_port}"), format!("{host}:{connect_port}"));
    if !valid_hostport(&hp) || !valid_hostport(&cp) || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err("Check the address, ports and code".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let p = run(Command::new(adb_bin()).args(["pair", &hp, &code]))?;
        if !p.to_lowercase().contains("success") {
            return Err(format!("Pairing failed: {p}"));
        }
        let c = run(Command::new(adb_bin()).args(["connect", &cp]))?;
        if c.to_lowercase().contains("connected") && !c.to_lowercase().contains("fail") {
            Ok(cp)
        } else {
            Err(format!("Paired, but connect failed: {c}"))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn adb_connect(serial: String) -> Result<String, String> {
    if !valid_hostport(&serial) {
        return Err("Bad address".into());
    }
    tauri::async_runtime::spawn_blocking(move || run(Command::new(adb_bin()).args(["connect", &serial])))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn mirror(serial: String) -> Result<(), String> {
    if !valid_hostport(&serial) {
        return Err("Bad address".into());
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let local = format!("{home}/.local/opt/scrcpy/scrcpy");
    let bin = if std::path::Path::new(&local).exists() { local } else { "scrcpy".to_string() };
    let server = format!("{home}/.local/opt/scrcpy/scrcpy-server");
    let mut c = Command::new(bin);
    c.args(["-s", &serial, "--window-title", "Phone", "--max-size", "1800"]).env("ADB", adb_bin());
    if std::path::Path::new(&server).exists() {
        c.env("SCRCPY_SERVER_PATH", server);
    }
    c.spawn().map(|_| ()).map_err(|e| format!("Could not start scrcpy: {e}"))
}

// ---------- phone commands ----------

fn my_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").map(|_| s))
        .and_then(|s| s.local_addr())
        .map(|a| a.ip().to_string())
        .unwrap_or_default()
}

fn desk_file(sh: &Shared) -> PathBuf {
    sh.dir.join("desktop.json")
}
pub fn read_desk_pub(sh: &Shared) -> Option<Desktop> {
    read_desk(sh)
}
fn read_desk(sh: &Shared) -> Option<Desktop> {
    std::fs::read_to_string(desk_file(sh)).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build()
}

#[tauri::command]
pub async fn pair_with(sh: State<'_, Link>, hosts: Vec<String>, port: Option<u16>, code: String, name: Option<String>) -> Result<String, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let port = port.unwrap_or(PORT);
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Phone".to_string());
        let body = json!({"code": code, "name": name, "ip": my_ip()}).to_string();
        let mut last = "No address given".to_string();
        let mut found: Option<(String, Value)> = None;
        for host in &hosts {
            let r = agent().post(&format!("http://{host}:{port}/pair")).send_string(&body);
            match r {
                Ok(resp) => {
                    let v: Value = serde_json::from_str(&resp.into_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                    found = Some((host.clone(), v));
                    break;
                }
                Err(ureq::Error::Status(_, resp)) => {
                    let v: Value = serde_json::from_str(&resp.into_string().unwrap_or_default()).unwrap_or(Value::Null);
                    return Err(v["error"].as_str().unwrap_or("Pairing refused").to_string());
                }
                Err(e) => last = format!("Could not reach the computer: {e}"),
            }
        }
        let (host, v) = found.ok_or(last)?;
        let d = Desktop {
            name: v["name"].as_str().unwrap_or("Computer").to_string(),
            host,
            hosts,
            port,
            token: v["token"].as_str().ok_or("Bad reply")?.to_string(),
            key: v["key"].as_str().unwrap_or("").to_string(),
        };
        std::fs::write(desk_file(&sh), serde_json::to_string(&d).unwrap()).map_err(|e| e.to_string())?;
        Ok(d.name)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn desktop_link(sh: State<Link>) -> Option<Desktop> {
    read_desk(&sh).map(|mut d| {
        d.token.clear();
        d.key.clear();
        d
    })
}

#[tauri::command]
pub fn unpair_desktop(sh: State<Link>) {
    let _ = std::fs::remove_file(desk_file(&sh));
}

fn get_json(sh: &Shared, path: &str) -> Result<Value, String> {
    let mut d = read_desk(sh).ok_or("Not paired")?;
    let mut order = vec![d.host.clone()];
    for h in &d.hosts {
        if !order.contains(h) {
            order.push(h.clone());
        }
    }
    let mut last = String::from("Computer not reachable");
    for h in order {
        let url = format!("http://{}:{}{}", h, d.port, path);
        match agent().get(&url).set("Authorization", &format!("Bearer {}", d.token)).call() {
            Ok(r) => {
                if h != d.host {
                    d.host = h; // remember the address that worked
                    let _ = std::fs::write(desk_file(sh), serde_json::to_string(&d).unwrap_or_default());
                }
                return serde_json::from_str(&r.into_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string());
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

#[tauri::command]
pub async fn inbox_poll(sh: State<'_, Link>) -> Result<Vec<String>, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let v = get_json(&sh, &format!("/inbox?ip={}", my_ip()))?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Pulls the computer's machine list (without passwords) and returns the entries not already on the phone.
#[tauri::command]
pub async fn desktop_devices(sh: State<'_, Link>) -> Result<Value, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || get_json(&sh, "/devices"))
        .await
        .map_err(|e| e.to_string())?
}
