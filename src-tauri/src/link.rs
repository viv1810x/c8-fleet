//! Pairing between the phone app and the computer app.
//!
//! The computer runs a small HTTP server on the home network. Nothing readable travels through it: every request is
//! one encrypted question and answer (see `fleet_proto::ask`). Pairing is keyed with the 6-digit code shown on the
//! computer, so the code itself is never sent; everything after that is keyed with the secret made while pairing.
use fleet_proto::{code_key, key_from_string, key_to_string, phone_id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::State;

pub const PORT: u16 = 47800;
const MAX_BODY: u64 = 256 * 1024;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Phone {
    pub token: String, // names this phone inside the computer app; never sent anywhere after pairing
    pub name: String,
    pub ip: String,
    #[serde(default)]
    pub adb: String, // unused; kept so older phones.json files still load
    pub key: String, // the secret this phone and the computer share
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Desktop {
    pub name: String,
    pub host: String,
    pub hosts: Vec<String>, // every address the computer showed (LAN, Tailscale…), tried in order
    pub port: u16,
    pub token: String,
    pub key: String, // the secret this phone and the computer share, made when pairing
}

pub struct Shared {
    pub dir: PathBuf,
    pub code: Mutex<(String, u32)>, // code, failed attempts
    pub phones: Mutex<Vec<Phone>>,
    pub queue: Mutex<HashMap<String, Vec<String>>>,
}

pub type Link = Arc<Shared>;

/// Writes a file only this user can read (it may hold passwords or keys), replacing the old one in one step so a
/// crash never leaves half a file.
pub fn write_private(path: &Path, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(data.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

fn rand_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    for c in b.chunks_mut(16) {
        let u = uuid::Uuid::new_v4();
        c.copy_from_slice(&u.as_bytes()[..c.len()]);
    }
    b
}
fn rand_code() -> String {
    let b: [u8; 4] = rand_bytes();
    format!("{:06}", u32::from_le_bytes(b) % 1_000_000)
}
fn rand_token() -> String {
    uuid::Uuid::new_v4().simple().to_string() + &uuid::Uuid::new_v4().simple().to_string()
}
/// A command that never opens a console window (Windows would flash one for every helper program otherwise).
fn quiet(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// This computer's name: Linux keeps it in a file, Windows in COMPUTERNAME, a Mac answers `hostname`.
fn host_name() -> String {
    let clean = |s: String| Some(s.trim().trim_end_matches(".local").to_string()).filter(|s| !s.is_empty());
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .and_then(clean)
        .or_else(|| std::env::var("COMPUTERNAME").ok().and_then(clean))
        .or_else(|| std::env::var("HOSTNAME").ok().and_then(clean))
        .or_else(|| {
            if cfg!(windows) {
                return None;
            }
            quiet("hostname").output().ok().filter(|o| o.status.success()).and_then(|o| clean(String::from_utf8_lossy(&o.stdout).into_owned()))
        })
        .unwrap_or_else(|| "Computer".into())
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
        let s = serde_json::to_string(&*self.phones.lock().unwrap()).unwrap_or_default();
        let _ = write_private(&self.dir.join("phones.json"), &s);
    }
    fn forget(&self, token: &str) {
        self.phones.lock().unwrap().retain(|p| p.token != token);
        self.queue.lock().unwrap().remove(token);
        self.save_phones();
    }
    fn devices_public(&self) -> Value {
        let list: Vec<Value> = std::fs::read_to_string(self.dir.join("devices.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // passwords, SSH keys and host keys of the other machines never leave this computer
        let mut out: Vec<Value> = list
            .into_iter()
            .map(|mut d| {
                if let Some(o) = d.as_object_mut() {
                    for k in ["pass", "key", "hostKey", "agentKey", "printerKey", "via", "camVia"] {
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

// ---------- computer: the little server the phone talks to ----------

fn reply(req: tiny_http::Request, status: u16, body: Value) {
    let r = tiny_http::Response::from_string(body.to_string())
        .with_status_code(status)
        .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap());
    let _ = req.respond(r);
}

fn reply_sealed(req: tiny_http::Request, a: fleet_proto::Answering, body: Value) {
    match a.seal(body.to_string().as_bytes()) {
        Ok(b) => {
            let r = tiny_http::Response::from_data(b).with_header(tiny_http::Header::from_bytes("Content-Type", "application/octet-stream").unwrap());
            let _ = req.respond(r);
        }
        Err(_) => reply(req, 500, json!({"error": "Could not answer"})),
    }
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
        let mut body = Vec::new();
        let _ = req.as_reader().take(MAX_BODY).read_to_end(&mut body);
        if req.method().as_str() != "POST" {
            reply(req, 404, json!({"error": "?"}));
            continue;
        }
        match path.as_str() {
            "/pair" => pair(&sh, req, &body),
            "/x" => exchange(&sh, req, &query, &body),
            _ => reply(req, 404, json!({"error": "?"})),
        }
    }
}

/// A phone pairs: its request only decrypts with the code on this computer's screen.
fn pair(sh: &Shared, req: tiny_http::Request, body: &[u8]) {
    let mut c = sh.code.lock().unwrap();
    match fleet_proto::answer(&code_key(&c.0), body) {
        Err(_) => {
            c.1 += 1;
            if c.1 >= 5 {
                *c = (rand_code(), 0); // too many wrong guesses: the code on screen changes
                drop(c);
                reply(req, 429, json!({"error": "Too many tries. A new code is on the computer."}));
            } else {
                drop(c);
                reply(req, 403, json!({"error": "Wrong code"}));
            }
        }
        Ok((q, answering)) => {
            *c = (rand_code(), 0); // single use
            drop(c);
            let j: Value = serde_json::from_slice(&q).unwrap_or(Value::Null);
            let key = key_to_string(&rand_bytes::<32>());
            let mut name: String = j["name"].as_str().unwrap_or("Phone").chars().take(40).collect();
            if name.trim().is_empty() {
                name = "Phone".into();
            }
            let phone = Phone { token: rand_token(), name, ip: j["ip"].as_str().unwrap_or("").chars().take(64).collect(), adb: String::new(), key: key.clone() };
            let token = phone.token.clone();
            sh.phones.lock().unwrap().push(phone);
            sh.save_phones();
            reply_sealed(req, answering, json!({"token": token, "name": host_name(), "key": key}));
        }
    }
}

/// Everything a paired phone asks afterwards. `p` in the address says which phone (a hash of its key, not a secret);
/// the request only decrypts with that phone's key.
fn exchange(sh: &Shared, req: tiny_http::Request, query: &str, body: &[u8]) {
    let id = query.split('&').find_map(|kv| kv.strip_prefix("p=")).unwrap_or("");
    let found = sh.phones.lock().unwrap().iter().find_map(|p| key_from_string(&p.key).filter(|k| phone_id(k) == id).map(|k| (p.token.clone(), k)));
    let Some((token, key)) = found else {
        return reply(req, 401, json!({"error": "Not paired"}));
    };
    let Ok((q, answering)) = fleet_proto::answer(&key, body) else {
        return reply(req, 400, json!({"error": "Unreadable request"}));
    };
    let j: Value = serde_json::from_slice(&q).unwrap_or(Value::Null);
    if let Some(ip) = j["ip"].as_str().filter(|s| !s.is_empty() && s.len() <= 64) {
        let mut ph = sh.phones.lock().unwrap();
        if let Some(p) = ph.iter_mut().find(|p| p.token == token) {
            if p.ip != ip {
                p.ip = ip.to_string();
                drop(ph);
                sh.save_phones();
            }
        }
    }
    match j["op"].as_str().unwrap_or("") {
        "devices" => reply_sealed(req, answering, sh.devices_public()),
        "inbox" => {
            let msgs = sh.queue.lock().unwrap().remove(&token).unwrap_or_default();
            reply_sealed(req, answering, json!(msgs));
        }
        "unpair" => {
            sh.forget(&token);
            crate::share::drop_session(&token);
            reply_sealed(req, answering, json!({"ok": true}));
        }
        _ => reply(req, 404, json!({"error": "?"})),
    }
}

/// Shows a phone's notification on this computer (it arrives over the phone's encrypted link).
pub fn show_notification(d: &Value) {
    let clip = |s: &str, n: usize| -> String { s.chars().filter(|c| !c.is_control() || *c == '\n').take(n).collect() };
    let app = clip(d["app"].as_str().unwrap_or("Phone"), 40);
    let title = clip(d["title"].as_str().unwrap_or(""), 80);
    let text = clip(d["text"].as_str().unwrap_or(""), 400);
    let head = if title.is_empty() { app } else { format!("{app}: {title}") };
    // The words are handed over as arguments or environment values, never pasted into a script, so a notification
    // cannot smuggle in commands.
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = quiet("osascript");
        c.args(["-e", "on run argv", "-e", "display notification (item -1 of argv) with title (item -2 of argv)", "-e", "end run", "--", &head, &text]);
        c
    } else if cfg!(windows) {
        let mut c = quiet("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", WINDOWS_TOAST]).env("FLEET_NOTE_TITLE", &head).env("FLEET_NOTE_TEXT", &text);
        c
    } else {
        let mut c = quiet("notify-send");
        c.args(["-a", "Fleet", "-i", "phone", "--", &head, &text]);
        c
    };
    let _ = cmd.spawn().map(|mut c| {
        std::thread::spawn(move || {
            let _ = c.wait(); // collect it, so no finished process is left hanging around
        })
    });
}

/// Shows a toast on Windows through the notification service every Windows 10 and 11 has.
const WINDOWS_TOAST: &str = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
$t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$n = $t.GetElementsByTagName('text'); \
$n.Item(0).AppendChild($t.CreateTextNode($env:FLEET_NOTE_TITLE)) > $null; \
$n.Item(1).AppendChild($t.CreateTextNode($env:FLEET_NOTE_TEXT)) > $null; \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($t))";

pub fn local_ips() -> Vec<String> {
    let mut v = vec![];
    // Linux lists every address (home network and Tailscale); elsewhere the address used to reach the network is enough
    let out = if cfg!(target_os = "linux") { quiet("ip").args(["-4", "-o", "addr", "show"]).output().ok() } else { None };
    if let Some(o) = out {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Some(a) = line.split_whitespace().skip_while(|w| *w != "inet").nth(1) {
                let ip = a.split('/').next().unwrap_or("");
                if !ip.starts_with("127.") && !ip.is_empty() {
                    v.push(ip.to_string());
                }
            }
        }
    }
    if v.is_empty() {
        let ip = my_ip(); // no packet is sent: this only asks the system which address it would use
        if !ip.is_empty() && !ip.starts_with("127.") && ip != "0.0.0.0" {
            v.push(ip);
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

/// The same link `fleet-qr` shows (address, SSH details, agent key, Tailscale address), from the installed Fleet Agent.
fn this_link() -> Option<String> {
    for c in agent_candidates() {
        if let Ok(o) = quiet(&c).args(["qr", "--link"]).output() {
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
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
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
        "agentPort": g("ap").parse::<u16>().unwrap_or(0), "agentKey": g("ak"), "tsHost": g("ts"),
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
        Ok(json!({ "qr": qr, "agent": agent, "name": host_name(), "code": code, "ips": ips }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- computer commands ----------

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
    // the web page never needs the phones' keys
    let phones: Vec<Value> = sh.phones.lock().unwrap().iter().map(|p| json!({"token": p.token, "name": p.name, "ip": p.ip})).collect();
    json!({ "code": code, "port": PORT, "qr": qr, "ips": ips, "phones": phones })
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
    sh.forget(&token);
    Ok(())
}

#[tauri::command]
pub fn send_to_phone(sh: State<Link>, token: String, text: String) {
    let mut q = sh.queue.lock().unwrap();
    let list = q.entry(token).or_default();
    if list.len() < 50 {
        list.push(text.chars().take(4000).collect());
    }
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
pub fn read_desk(sh: &Shared) -> Option<Desktop> {
    std::fs::read_to_string(desk_file(sh)).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn http(secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(secs)).build()
}

fn body_of(r: ureq::Response) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    r.into_reader().take(8 * 1024 * 1024).read_to_end(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}

/// Addresses to try for a `host:port` URL: IPv6 literals need brackets.
fn addr(h: &str, port: u16) -> String {
    if h.contains(':') && !h.starts_with('[') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

/// Pairs this phone with the computer app at one of `hosts`, using the code on its screen.
pub fn do_pair(sh: &Shared, hosts: Vec<String>, port: Option<u16>, code: &str, name: Option<String>) -> Result<String, String> {
    let port = port.unwrap_or(PORT);
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        return Err("Enter the 6-digit code shown on the computer".into());
    }
    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Phone".to_string());
    let hello = json!({"name": name, "ip": my_ip()}).to_string();
    let mut last = "Enter the computer's address".to_string();
    let mut found: Option<(String, Value)> = None;
    for host in hosts.iter().map(|h| h.trim()).filter(|h| !h.is_empty()) {
        let (asked, wire) = fleet_proto::ask(&code_key(&code), hello.as_bytes()).map_err(|e| e.to_string())?;
        match http(5).post(&format!("http://{}/pair", addr(host, port))).send_bytes(&wire) {
            Ok(resp) => {
                let plain = asked.answer(&body_of(resp)?).map_err(|_| "The computer's answer could not be read. Update Fleet on both devices.".to_string())?;
                found = Some((host.to_string(), serde_json::from_slice(&plain).map_err(|e| e.to_string())?));
                break;
            }
            Err(ureq::Error::Status(404, _)) => return Err("The computer runs an older Fleet. Update it, then pair again.".into()),
            Err(ureq::Error::Status(_, resp)) => {
                let v: Value = serde_json::from_str(&resp.into_string().unwrap_or_default()).unwrap_or(Value::Null);
                return Err(v["error"].as_str().unwrap_or("Pairing refused").to_string());
            }
            Err(e) => last = format!("Could not reach the computer: {e}"),
        }
    }
    let (host, v) = found.ok_or(last)?;
    let key = v["key"].as_str().filter(|k| key_from_string(k).is_some()).ok_or("Bad reply")?;
    let d = Desktop {
        name: v["name"].as_str().unwrap_or("Computer").to_string(),
        host,
        hosts,
        port,
        token: v["token"].as_str().ok_or("Bad reply")?.to_string(),
        key: key.to_string(),
    };
    write_private(&desk_file(sh), &serde_json::to_string(&d).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(d.name)
}

#[tauri::command]
pub async fn pair_with(sh: State<'_, Link>, hosts: Vec<String>, port: Option<u16>, code: String, name: Option<String>) -> Result<String, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || do_pair(&sh, hosts, port, &code, name)).await.map_err(|e| e.to_string())?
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

/// One encrypted question to the paired computer. `Err("UNPAIRED")` when the computer no longer knows this phone
/// (the pairing is then removed here too).
pub fn ask_computer(sh: &Shared, op: &str, secs: u64) -> Result<Value, String> {
    let mut d = read_desk(sh).ok_or("Not paired")?;
    let key = key_from_string(&d.key).ok_or("Pair this phone with the computer again (it needs a new key)")?;
    let id = phone_id(&key);
    let question = json!({"op": op, "ip": my_ip()}).to_string();
    let mut order = vec![d.host.clone()];
    for h in &d.hosts {
        if !order.contains(h) {
            order.push(h.clone());
        }
    }
    let mut last = String::from("Computer not reachable");
    for h in order {
        let (asked, wire) = fleet_proto::ask(&key, question.as_bytes()).map_err(|e| e.to_string())?;
        match http(secs).post(&format!("http://{}/x?p={id}", addr(&h, d.port))).send_bytes(&wire) {
            Ok(r) => {
                let plain = asked.answer(&body_of(r)?).map_err(|_| "The computer's answer could not be read".to_string())?;
                if h != d.host {
                    d.host = h; // remember the address that worked
                    let _ = write_private(&desk_file(sh), &serde_json::to_string(&d).unwrap_or_default());
                }
                return serde_json::from_slice(&plain).map_err(|e| e.to_string());
            }
            Err(ureq::Error::Status(401, _)) => {
                // the computer does not know this phone any more: it was unpaired there
                clear_desktop(sh);
                return Err("UNPAIRED".into());
            }
            Err(ureq::Error::Status(404, _)) => last = "The computer runs an older Fleet. Update it, then pair again.".into(),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// Unpairs this phone and tells the computer so it forgets the phone too (if it cannot be reached, the computer keeps
/// the entry until someone removes it there).
#[tauri::command]
pub async fn unpair_desktop(sh: State<'_, Link>) -> Result<(), String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = ask_computer(&sh, "unpair", 3);
        clear_desktop(&sh);
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn inbox_poll(sh: State<'_, Link>) -> Result<Vec<String>, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let v = ask_computer(&sh, "inbox", 5)?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Pulls the computer's machine list (without passwords) and returns the entries not already on the phone.
#[tauri::command]
pub async fn desktop_devices(sh: State<'_, Link>) -> Result<Value, String> {
    let sh = sh.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ask_computer(&sh, "devices", 8)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fleet-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A phone pairs with the code, talks to the computer, and unpairs: nothing readable is on the wire, a wrong
    /// code is refused, and after unpairing the computer no longer knows the phone.
    #[test]
    fn pair_talk_unpair() {
        let (cdir, pdir) = (temp("computer"), temp("phone"));
        let computer: Link = Arc::new(Shared::new(cdir.clone()));
        let phone = Shared::new(pdir.clone());
        let c2 = computer.clone();
        std::thread::spawn(move || serve(c2));
        std::thread::sleep(Duration::from_millis(400));
        let hosts = vec!["127.0.0.1".to_string()];

        let code = computer.code.lock().unwrap().0.clone();
        let wrong = if code == "000000" { "111111" } else { "000000" };
        assert_eq!(do_pair(&phone, hosts.clone(), None, wrong, None).unwrap_err(), "Wrong code");
        assert!(computer.phones.lock().unwrap().is_empty());
        assert_eq!(computer.code.lock().unwrap().0, code, "one wrong guess keeps the code");

        do_pair(&phone, hosts.clone(), None, &code, Some("Test phone".into())).unwrap();
        assert_ne!(computer.code.lock().unwrap().0, code, "the code is single use");
        let saved = computer.phones.lock().unwrap().clone();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name, "Test phone");
        let desk = read_desk(&phone).unwrap();
        assert_eq!(desk.key, saved[0].key, "both sides hold the same key");

        // the pairing request and its answer carry neither the code nor the key in the clear
        let (asked, wire) = fleet_proto::ask(&code_key("123456"), br#"{"name":"x"}"#).unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains("123456") && !String::from_utf8_lossy(&wire).contains("name"));
        drop(asked);

        computer.queue.lock().unwrap().entry(saved[0].token.clone()).or_default().push("hello phone".into());
        assert_eq!(ask_computer(&phone, "inbox", 3).unwrap(), json!(["hello phone"]));
        assert_eq!(ask_computer(&phone, "inbox", 3).unwrap(), json!([]));
        assert!(ask_computer(&phone, "devices", 3).unwrap().is_array());

        // someone without the key gets nothing
        let id = phone_id(&key_from_string(&desk.key).unwrap());
        let (_, forged) = fleet_proto::ask(&[1u8; 32], br#"{"op":"inbox"}"#).unwrap();
        match http(3).post(&format!("http://127.0.0.1:{PORT}/x?p={id}")).send_bytes(&forged) {
            Err(ureq::Error::Status(400, _)) => {}
            other => panic!("expected 400, got {:?}", other.map(|r| r.status())),
        }

        ask_computer(&phone, "unpair", 3).unwrap();
        assert!(computer.phones.lock().unwrap().is_empty(), "computer forgot the phone");
        assert_eq!(ask_computer(&phone, "inbox", 3).unwrap_err(), "UNPAIRED");
        assert!(read_desk(&phone).is_none(), "the phone forgot the computer too");
        let _ = std::fs::remove_dir_all(&cdir);
        let _ = std::fs::remove_dir_all(&pdir);
    }

    #[test]
    fn private_files() {
        let dir = temp("private");
        let p = dir.join("x.json");
        write_private(&p, "one").unwrap();
        write_private(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
