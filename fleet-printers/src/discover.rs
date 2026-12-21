//! Finding printers on the home network, and working out what kind of printer sits at an address.
//!
//! Elegoo printers answer a broadcast, and Bambu Lab printers announce themselves every few seconds.
//! The others (and those two as well) are found by looking for their well-known ports on every address
//! of the local network (the same 254 addresses a slicer would search), then asking each one that
//! answers what it is. Only private home-network ranges are searched.
use crate::{http::Http, R};
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

const PORTS: [u16; 5] = [7125, 80, 5000, 8883, 9999];

/// This machine's address on the local network (no packet is sent to find it).
fn local_v4() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(a) if !a.is_loopback() && !a.is_unspecified() => Some(a),
        _ => None,
    }
}

/// A home-network address: 10.x, 172.16-31.x, 192.168.x (not the carrier's or a VPN's range).
fn home(a: Ipv4Addr) -> bool {
    let o = a.octets();
    o[0] == 10 || (o[0] == 172 && (16..32).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
}

pub(crate) fn entry(kind: &str, host: &str, port: u16, name: &str, model: &str, id: &str, needs_key: bool) -> Value {
    json!({"printer": kind, "host": host, "port": port, "name": name, "model": model, "id": id, "needsKey": needs_key})
}

/// Asks Elegoo printers to say who they are: a broadcast, and the same question to each address
/// (some networks do not pass broadcasts between Wi-Fi and cable).
pub(crate) fn sdcp_ask(targets: &[SocketAddr], broadcast: bool, wait: Duration) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    let Ok(s) = UdpSocket::bind("0.0.0.0:0") else { return found };
    let _ = s.set_broadcast(true);
    let _ = s.set_read_timeout(Some(Duration::from_millis(150)));
    if broadcast {
        let _ = s.send_to(b"M99999", "255.255.255.255:3000");
    }
    for t in targets {
        let _ = s.send_to(b"M99999", t);
    }
    let (began, mut buf) = (Instant::now(), [0u8; 8192]);
    while began.elapsed() < wait {
        let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(&buf[..n]) else { continue };
        let d = if v["Data"].is_object() { &v["Data"] } else { &v };
        let id = d["MainboardID"].as_str().unwrap_or("");
        if id.is_empty() || found.iter().any(|f| f["id"] == id) {
            continue;
        }
        let ip = d["MainboardIP"].as_str().filter(|i| crate::host_ok(i)).map(String::from).unwrap_or_else(|| from.ip().to_string());
        let model = d["MachineName"].as_str().unwrap_or("Elegoo");
        let mut e = entry("sdcp", &ip, 3030, d["Name"].as_str().filter(|n| !n.is_empty()).unwrap_or(model), model, id, false);
        // printers of the first generation speak another way (through a broker); Fleet cannot yet
        if d["ProtocolVersion"].as_str().unwrap_or("V3").to_ascii_uppercase().starts_with("V1") {
            e["unsupported"] = json!("This Elegoo printer's software is too old for Fleet. Update the printer's firmware, then try again.");
        }
        found.push(e);
    }
    found
}

/// What answers on this port of this host, if it is a printer Fleet knows.
fn identify(host: &str, port: u16) -> Option<Value> {
    if port == 8883 {
        return crate::bambu::probe(host, port);
    }
    if port == 9999 {
        return crate::creality::probe(host, port);
    }
    let h = Http::new(format!("http://{host}:{port}"), 3);
    let res = |v: Value| if v["result"].is_object() { v["result"].clone() } else { v };
    // Klipper's Moonraker, on its own port or behind the printer's web page
    match h.json("GET", "/server/info", None) {
        Ok(v) if res(v.clone())["klippy_state"].is_string() => {
            let name = h.json("GET", "/printer/info", None).ok().map(res).and_then(|i| i["hostname"].as_str().map(String::from)).unwrap_or_default();
            return Some(entry("moonraker", host, port, if name.is_empty() { "Klipper printer" } else { &name }, "Klipper", "", false));
        }
        // locked: Moonraker says so in its own way, which tells it from other things that want a sign-in
        Err(f) if f.status == 401 && (port == 7125 || (f.text.contains("\"error\"") && f.text.contains("Unauthorized"))) => return Some(entry("moonraker", host, port, "Klipper printer", "Klipper", "", true)),
        _ => {}
    }
    if port == 7125 {
        return None;
    }
    match h.json("GET", "/api/version", None) {
        Ok(v) => {
            let text = v["text"].as_str().unwrap_or("");
            if text.contains("PrusaLink") || v["capabilities"].is_object() {
                return Some(entry("prusalink", host, port, v["hostname"].as_str().filter(|n| !n.is_empty()).unwrap_or("Prusa printer"), "Prusa", "", false));
            }
            // (Klipper's Moonraker answers here too, pretending to be OctoPrint for slicers' sake)
            if text.contains("OctoPrint") && !text.contains("Moonraker") {
                // no name yet: the printer's own name is asked for once there is a key
                return Some(entry("octoprint", host, port, "", "OctoPrint", "", true));
            }
            None
        }
        Err(f) if f.status == 401 || f.status == 403 => {
            // OctoPrint says so itself (the plugin that hands out keys answers without one)
            if h.raw("GET", "/plugin/appkeys/probe", None, &[]).is_ok() {
                return Some(entry("octoprint", host, port, "", "OctoPrint", "", true));
            }
            let a = f.auth.to_ascii_lowercase();
            if f.status == 401 && (a.contains("digest") || a.contains("printer api") || a.contains("apikey")) {
                return Some(entry("prusalink", host, port, "Prusa printer", "Prusa", "", true));
            }
            None
        }
        // nothing there speaks HTTP: a Bambu Lab printer whose port is not the usual one?
        Err(f) if f.status == 0 => crate::bambu::probe(host, port),
        // a Creality printer whose port is not the usual one (only asked on a port that was typed in)
        Err(f) if f.status == 404 && !PORTS.contains(&port) => crate::creality::probe(host, port),
        _ => None,
    }
}

/// The best answer per host: Klipper on its own port before the same printer seen through its web page.
fn tidy(mut all: Vec<Value>) -> Vec<Value> {
    let rank = |e: &Value| match (e["printer"].as_str().unwrap_or(""), e["port"].as_u64().unwrap_or(0)) {
        ("moonraker", 7125) => 0,
        ("moonraker", _) => 1,
        ("sdcp", _) => 2,
        // (its own place in the order, so that the same printer found twice ends up side by side)
        ("bambu", _) => 3,
        ("creality", _) => 4,
        ("octoprint", _) => 5,
        _ => 6,
    };
    all.sort_by_key(|e| (e["host"].as_str().unwrap_or("").to_string(), rank(e)));
    all.dedup_by(|b, a| a["host"] == b["host"] && (a["printer"] == b["printer"] || a["printer"] == "moonraker"));
    all.sort_by_key(|e| e["name"].as_str().unwrap_or("").to_lowercase());
    all
}

/// Looks for printers on the local network: `{found: [{printer, host, port, name, model, id, needsKey}]}`.
pub fn run() -> R {
    // for tests: look at exactly these addresses ("127.0.0.1:47125,...") instead of the network
    let only: Vec<(Ipv4Addr, u16)> = std::env::var("FLEET_PRINTER_SCAN").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse::<std::net::SocketAddrV4>().ok()).map(|a| (*a.ip(), a.port())).collect()).unwrap_or_default();
    let (hosts, jobs): (Vec<Ipv4Addr>, Vec<(Ipv4Addr, u16)>) = if only.is_empty() {
        let me = local_v4().ok_or("This device is not connected to a network.")?;
        if !home(me) {
            return Err("Fleet only looks for printers on a home network. Connect to your Wi-Fi first, or enter the printer's address by hand.".into());
        }
        let o = me.octets();
        let hosts: Vec<Ipv4Addr> = (1..255u8).filter(|&n| n != o[3]).map(|n| Ipv4Addr::new(o[0], o[1], o[2], n)).collect();
        let jobs = hosts.iter().flat_map(|&h| PORTS.iter().map(move |&p| (h, p))).collect();
        (hosts, jobs)
    } else {
        let mut hosts: Vec<Ipv4Addr> = only.iter().map(|x| x.0).collect();
        hosts.dedup();
        (hosts, only.clone())
    };
    let (next, open) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let mut found = Vec::new();
    // Bambu Lab printers say their name only in their announcements: those are listened for all the while,
    // and a little longer when the search below finds one that has not announced itself yet
    let unnamed: Mutex<Option<Vec<String>>> = Mutex::new(None);
    let named = |heard: &[Value]| matches!(&*unnamed.lock().unwrap(), Some(hosts) if hosts.iter().all(|h| heard.iter().any(|e| e["host"] == h.as_str())));
    let mut announced = Vec::new();
    std::thread::scope(|outer| {
    let ear = outer.spawn(|| crate::bambu::listen(Duration::from_millis(5600), &named));
    std::thread::scope(|s| {
        let udp = s.spawn(|| sdcp_ask(&hosts.iter().map(|&h| SocketAddr::new(IpAddr::V4(h), 3000)).collect::<Vec<_>>(), only.is_empty(), Duration::from_millis(if only.is_empty() { 2200 } else { 900 })));
        for _ in 0..96 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&(ip, port)) = jobs.get(i) else { break };
                if TcpStream::connect_timeout(&SocketAddr::new(IpAddr::V4(ip), port), Duration::from_millis(350)).is_ok() {
                    open.lock().unwrap().push((ip, port));
                }
            });
        }
        found = udp.join().unwrap_or_default();
    });
    let open = open.into_inner().unwrap();
    let (next, seen) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..open.len().min(24) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(&(ip, port)) = open.get(i) else { break };
                if let Some(e) = identify(&ip.to_string(), port) {
                    seen.lock().unwrap().push(e);
                }
            });
        }
    });
    let seen = seen.into_inner().unwrap();
    *unnamed.lock().unwrap() = Some(seen.iter().filter(|e| e["printer"] == "bambu").filter_map(|e| e["host"].as_str().map(String::from)).collect());
    announced = ear.join().unwrap_or_default();
    found.extend(seen);
    });
    // (first, so that the entry with the printer's name is the one kept)
    announced.extend(found);
    Ok(json!({"found": tidy(announced)}))
}

/// What kind of printer is at this address (typed in by hand; a whole web address is fine too).
pub fn probe(input: &str) -> R {
    let t = input.trim().trim_start_matches("http://").trim_start_matches("https://");
    let t = t.split(['/', '?']).next().unwrap_or("");
    let (host, hint) = match t.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h, p.parse::<u16>().ok()),
        _ => (t, None),
    };
    if !crate::host_ok(host) {
        return Err("Enter the printer's address, for example 192.168.1.50".into());
    }
    let mut ports: Vec<u16> = hint.into_iter().chain(PORTS).collect();
    ports.dedup();
    let (mut found, seen) = (Vec::new(), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        let udp = s.spawn(|| match (host, 3000).to_socket_addrs().ok().and_then(|mut a| a.find(|x| x.is_ipv4())) {
            Some(a) => sdcp_ask(&[a], false, Duration::from_millis(1500)),
            None => Vec::new(),
        });
        for &p in &ports {
            let seen = &seen;
            s.spawn(move || {
                if let Some(e) = identify(host, p) {
                    seen.lock().unwrap().push(e);
                }
            });
        }
        found = udp.join().unwrap_or_default();
    });
    // an Elegoo printer answers with its own address; keep the one that was typed (it may be a name)
    for f in &mut found {
        f["host"] = json!(host);
    }
    found.extend(seen.into_inner().unwrap());
    // a port that was typed in is meant: what answers there comes first
    if let Some(e) = hint.and_then(|p| found.iter().find(|e| e["port"].as_u64() == Some(p as u64))) {
        return Ok(e.clone());
    }
    tidy(found).into_iter().next().ok_or_else(|| format!("No printer answered at {host}. Fleet knows Klipper (Moonraker), OctoPrint, PrusaLink, Elegoo, Bambu Lab and Creality printers; check the address and that the printer is on."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_networks_are_searched() {
        assert!(home(Ipv4Addr::new(192, 168, 1, 20)) && home(Ipv4Addr::new(10, 0, 0, 5)) && home(Ipv4Addr::new(172, 20, 1, 1)));
        assert!(!home(Ipv4Addr::new(100, 101, 102, 103)), "Tailscale's range is not the home network");
        assert!(!home(Ipv4Addr::new(8, 8, 8, 8)) && !home(Ipv4Addr::new(172, 32, 0, 1)) && !home(Ipv4Addr::new(192, 169, 0, 1)));
    }

    #[test]
    fn one_entry_per_printer() {
        let all = vec![entry("moonraker", "10.0.0.5", 80, "b", "Klipper", "", false), entry("moonraker", "10.0.0.5", 7125, "b", "Klipper", "", false), entry("octoprint", "10.0.0.5", 5000, "c", "OctoPrint", "", true), entry("sdcp", "10.0.0.7", 3030, "a", "Centauri Carbon", "abc", false)];
        let t = tidy(all);
        // a Klipper printer also answers the way OctoPrint does (so slicers can send to it): it is one printer
        assert_eq!(t.len(), 2);
        assert_eq!((t[0]["name"].as_str(), t[1]["printer"].as_str(), t[1]["port"].as_u64()), (Some("a"), Some("moonraker"), Some(7125)));
        let two = tidy(vec![entry("octoprint", "10.0.0.5", 5000, "c", "OctoPrint", "", true), entry("prusalink", "10.0.0.6", 80, "d", "Prusa", "", true)]);
        assert_eq!(two.len(), 2);
        // a Bambu Lab printer that announced itself and was also found by its port: the entry with its name stays
        let both = tidy(vec![entry("bambu", "10.0.0.9", 8883, "Workshop", "P1S", "01P", true), entry("sdcp", "10.0.0.9", 3030, "e", "Centauri Carbon", "abc", false), entry("bambu", "10.0.0.9", 8883, "", "Bambu Lab", "01P", true)]);
        assert_eq!(both.iter().filter(|e| e["printer"] == "bambu").map(|e| e["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Workshop"]);
    }
}
