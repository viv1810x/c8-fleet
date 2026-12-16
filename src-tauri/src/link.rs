//! Pairing between the phone app and the desktop app.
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
    #[serde(default)]
    pub adb: String, // unused; kept so older phones.json files still load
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
                let msgs = sh.queue.lock().unwrap().remove(&tok).unwrap_or_default();
                reply(req, 200, json!(msgs));
            }
            ("POST", "/unpair") => {
                sh.phones.lock().unwrap().retain(|p| p.token != tok);
                sh.queue.lock().unwrap().remove(&tok);
                sh.save_phones();
                crate::share::drop_session(&tok);
                reply(req, 200, json!({"ok": true}));
            }
            _ => reply(req, 404, json!({"error": "?"})),
        }
    }
}

pub fn local_ips() -> Vec<String> {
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

/// Unpairs a phone here and tells the phone, if it is connected right now. If it is not, the phone finds out the
/// next time it checks in (the computer no longer knows it) and unpairs itself.
#[tauri::command]
pub async fn forget_phone(sh: State<'_, Link>, token: String) -> Result<(), String> {
    crate::share::tell_unpair(&token).await;
    sh.phones.lock().unwrap().retain(|p| p.token != token);
    sh.queue.lock().unwrap().remove(&token);
    sh.save_phones();
    Ok(())
}

#[tauri::command]
pub fn send_to_phone(sh: State<Link>, token: String, text: String) {
    sh.queue.lock().unwrap().entry(token).or_default().push(text);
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

pub fn clear_desktop(sh: &Shared) {
    let _ = std::fs::remove_file(desk_file(sh));
}

/// Unpairs this phone and tells the computer so it forgets the phone too (if it cannot be reached, the computer keeps
/// the entry until someone removes it there).
#[tauri::command]
pub async fn unpair_desktop(sh: State<'_, Link>) -> Result<(), String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(d) = read_desk(&sh) {
            let mut order = vec![d.host.clone()];
            for h in &d.hosts {
                if !order.contains(h) {
                    order.push(h.clone());
                }
            }
            let a = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
            for h in order {
                let url = format!("http://{}:{}/unpair", h, d.port);
                if a.post(&url).set("Authorization", &format!("Bearer {}", d.token)).send_string("{}").is_ok() {
                    break;
                }
            }
        }
        clear_desktop(&sh);
    })
    .await
    .map_err(|e| e.to_string())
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
            Err(ureq::Error::Status(401, _)) => {
                // the computer does not know this phone any more: it was unpaired there
                clear_desktop(sh);
                return Err("UNPAIRED".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A phone unpairs itself: the computer forgets it, and a later check-in with the old token is refused.
    #[test]
    fn phone_unpair_reaches_the_computer() {
        let dir = std::env::temp_dir().join(format!("fleet-unpair-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sh: Link = Arc::new(Shared::new(dir.clone()));
        sh.phones.lock().unwrap().push(Phone { token: "abc".into(), name: "Test phone".into(), ip: String::new(), adb: String::new(), key: String::new() });
        let s2 = sh.clone();
        std::thread::spawn(move || serve(s2));
        std::thread::sleep(Duration::from_millis(400));
        let a = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
        let url = |p: &str| format!("http://127.0.0.1:{PORT}{p}");
        assert!(a.get(&url("/inbox")).set("Authorization", "Bearer abc").call().is_ok(), "paired phone is accepted");
        assert!(a.post(&url("/unpair")).set("Authorization", "Bearer abc").send_string("{}").is_ok());
        assert!(sh.phones.lock().unwrap().is_empty(), "computer forgot the phone");
        match a.get(&url("/inbox")).set("Authorization", "Bearer abc").call() {
            Err(ureq::Error::Status(401, _)) => {}
            other => panic!("expected 401, got {:?}", other.map(|r| r.status())),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
