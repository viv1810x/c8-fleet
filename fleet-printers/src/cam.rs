//! Cameras, one picture per request: the printer's own camera (a snapshot address, or an MJPEG stream
//! that is read in the background and whose newest picture is handed out), any camera address typed in
//! by hand, or a USB camera on the machine this runs on (Linux; read with ffmpeg or GStreamer).
//!
//! A stream or a USB camera is only kept open while pictures are being asked for.
use crate::{driver, Cfg, R};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Where a printer's pictures come from.
pub enum Src {
    /// addresses to try in turn; each may answer with one picture or with an endless MJPEG stream
    Urls(Vec<String>),
    /// the picture itself (printers whose camera needs the printer's key)
    Bytes(Vec<u8>),
}

/// What an address turned out to be.
#[derive(Clone)]
enum Kind {
    Stream,
    Snap,
    /// no camera there (when it was tried, and what was wrong)
    Bad(Instant, String),
}

const IDLE: Duration = Duration::from_secs(12);

struct Feed {
    latest: Mutex<Option<Arc<Vec<u8>>>>,
    n: AtomicU64,
    used: Mutex<Instant>,
    dead: AtomicBool,
    why: Mutex<String>,
}

impl Feed {
    fn idle(&self) -> bool {
        self.used.lock().unwrap().elapsed() > IDLE
    }
    fn fail(&self, why: String) {
        *self.why.lock().unwrap() = why;
        self.dead.store(true, Ordering::SeqCst);
    }
}

static FEEDS: Mutex<Option<HashMap<String, Arc<Feed>>>> = Mutex::new(None);
static KINDS: Mutex<Option<HashMap<String, Kind>>> = Mutex::new(None);

/// Cuts a stream of bytes into JPEG pictures. It walks the JPEG's own structure, so a small picture
/// embedded in a camera's notes (EXIF) is not taken for the end of the picture.
#[derive(Default)]
pub struct Split {
    buf: Vec<u8>,
    pos: usize,
    in_scan: bool,
}

impl Split {
    pub fn push(&mut self, data: &[u8], out: &mut dyn FnMut(Vec<u8>)) {
        self.buf.extend_from_slice(data);
        loop {
            if self.pos == 0 {
                // find the start of a picture; whatever comes before it (stream headers) goes
                match self.buf.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF]) {
                    Some(i) => {
                        self.buf.drain(..i);
                        self.pos = 2;
                        self.in_scan = false;
                    }
                    None => {
                        let keep = self.buf.len().min(2);
                        self.buf.drain(..self.buf.len() - keep);
                        return;
                    }
                }
            }
            let b = &self.buf;
            if self.in_scan {
                // picture data: runs until a marker that is not a restart marker or a stuffed FF
                let mut i = self.pos;
                let mut found = false;
                while i + 1 < b.len() {
                    if b[i] != 0xFF {
                        i += 1;
                    } else if b[i + 1] == 0x00 || (0xD0..=0xD7).contains(&b[i + 1]) {
                        i += 2;
                    } else if b[i + 1] == 0xFF {
                        i += 1;
                    } else {
                        found = true;
                        break;
                    }
                }
                self.pos = i;
                if !found {
                    break;
                }
                self.in_scan = false;
            }
            if self.pos + 4 > b.len() {
                break;
            }
            if b[self.pos] != 0xFF {
                // not a JPEG after all: skip this start and look for the next one
                self.buf.drain(..2);
                self.pos = 0;
                continue;
            }
            let m = b[self.pos + 1];
            if m == 0xD9 {
                let rest = self.buf.split_off(self.pos + 2);
                out(std::mem::replace(&mut self.buf, rest));
                self.pos = 0;
                continue;
            }
            if m == 0xFF {
                self.pos += 1;
                continue;
            }
            if m == 0x01 || (0xD0..=0xD7).contains(&m) {
                self.pos += 2;
                continue;
            }
            let len = u16::from_be_bytes([b[self.pos + 2], b[self.pos + 3]]) as usize;
            if self.pos + 2 + len > b.len() {
                break;
            }
            self.pos += 2 + len;
            self.in_scan = m == 0xDA;
        }
        if self.buf.len() > 24 << 20 {
            self.buf.clear();
            self.pos = 0;
        }
    }
}

fn feed_loop(mut src: impl Read, feed: &Feed) {
    let mut split = Split::default();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match src.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => split.push(&chunk[..n], &mut |jpeg| {
                *feed.latest.lock().unwrap() = Some(Arc::new(jpeg));
                feed.n.fetch_add(1, Ordering::Relaxed);
            }),
        }
        if feed.idle() {
            break;
        }
    }
}

fn open_url(url: &str, secs: u64) -> Result<ureq::Response, String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(4)).timeout_read(Duration::from_secs(secs)).redirects(3).build();
    agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(c, _) => format!("The camera answered with an error ({c})."),
        _ => "Cannot reach the camera. Check its address and that it is on.".to_string(),
    })
}

/// The commands that can read a USB camera, best first.
fn device_cmds(dev: &str) -> Vec<(&'static str, Vec<String>)> {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if dev == "test" {
        return vec![("ffmpeg", v(&["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=640x480:rate=10", "-q:v", "5", "-f", "mjpeg", "pipe:1"]))];
    }
    vec![
        // most USB cameras make JPEG themselves: pass it through untouched
        ("ffmpeg", v(&["-hide_banner", "-loglevel", "error", "-f", "v4l2", "-input_format", "mjpeg", "-video_size", "1280x720", "-i", dev, "-c:v", "copy", "-f", "mjpeg", "pipe:1"])),
        ("ffmpeg", v(&["-hide_banner", "-loglevel", "error", "-f", "v4l2", "-video_size", "1280x720", "-i", dev, "-r", "10", "-q:v", "5", "-f", "mjpeg", "pipe:1"])),
        ("ffmpeg", v(&["-hide_banner", "-loglevel", "error", "-f", "v4l2", "-i", dev, "-r", "10", "-q:v", "5", "-f", "mjpeg", "pipe:1"])),
        ("gst-launch-1.0", v(&["-q", "v4l2src", &format!("device={dev}"), "!", "decodebin", "!", "videoconvert", "!", "videorate", "!", "video/x-raw,framerate=10/1", "!", "jpegenc", "quality=75", "!", "fdsink", "fd=1"])),
    ]
}

fn device_loop(dev: &str, feed: &Arc<Feed>) {
    let mut missing = 0;
    let cmds = device_cmds(dev);
    for (prog, args) in &cmds {
        let child = std::process::Command::new(prog).args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(_) => {
                missing += 1;
                continue;
            }
        };
        let out = child.stdout.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        // stops the reader when nobody asks for pictures any more, or when no picture ever comes
        let (c2, f2, began) = (child.clone(), feed.clone(), Instant::now());
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        std::thread::spawn(move || {
            while !d2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(500));
                let silent = f2.n.load(Ordering::Relaxed) == 0 && began.elapsed() > Duration::from_secs(6);
                if f2.idle() || silent {
                    let _ = c2.lock().unwrap().kill();
                    break;
                }
            }
        });
        feed_loop(out, feed);
        done.store(true, Ordering::SeqCst);
        let _ = child.lock().unwrap().kill();
        let _ = child.lock().unwrap().wait();
        if feed.n.load(Ordering::Relaxed) > 0 {
            return; // it worked until it was no longer needed (or the camera was unplugged)
        }
    }
    feed.fail(if missing == cmds.len() { "That computer needs ffmpeg or GStreamer to read its camera. Install one of them there.".into() } else { "The camera could not be opened. Another program may be using it.".into() });
}

/// The newest picture of a stream or USB camera, starting to read it if nobody is yet.
fn from_feed(name: &str) -> Result<Vec<u8>, String> {
    let feed = {
        let mut g = FEEDS.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        map.retain(|_, f| !f.dead.load(Ordering::SeqCst));
        match map.get(name) {
            Some(f) => f.clone(),
            None => {
                let f = Arc::new(Feed { latest: Mutex::new(None), n: AtomicU64::new(0), used: Mutex::new(Instant::now()), dead: AtomicBool::new(false), why: Mutex::new(String::new()) });
                map.insert(name.to_string(), f.clone());
                let (f2, name2) = (f.clone(), name.to_string());
                std::thread::spawn(move || {
                    if name2.starts_with("http") {
                        match open_url(&name2, 10) {
                            Ok(resp) => {
                                feed_loop(resp.into_reader(), &f2);
                                f2.fail("The camera stopped sending pictures.".into());
                            }
                            Err(e) => f2.fail(e),
                        }
                    } else {
                        device_loop(&name2, &f2);
                        f2.fail("The camera stopped sending pictures.".into());
                    }
                });
                f
            }
        }
    };
    *feed.used.lock().unwrap() = Instant::now();
    let began = Instant::now();
    loop {
        if let Some(j) = feed.latest.lock().unwrap().clone() {
            return Ok(j.as_ref().clone());
        }
        if feed.dead.load(Ordering::SeqCst) {
            let why = feed.why.lock().unwrap().clone();
            return Err(if why.is_empty() { "The camera sent no picture.".into() } else { why });
        }
        if began.elapsed() > Duration::from_secs(9) {
            return Err("The camera sent no picture.".into());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn from_snap(url: &str) -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    open_url(url, 8)?.into_reader().take(16 << 20).read_to_end(&mut b).map_err(|_| "The camera's picture did not arrive completely.".to_string())?;
    Ok(b)
}

fn is_picture(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8]) || b.starts_with(&[0x89, b'P', b'N', b'G'])
}

fn note(url: &str, k: Kind) {
    let mut g = KINDS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 200 {
        m.clear();
    }
    m.insert(url.to_string(), k);
}

/// An address of unknown kind: looks at what it answers with, once. An address without a camera
/// is left alone for a while, so asking again and again costs nothing.
fn from_auto(url: &str) -> Result<Vec<u8>, String> {
    let known = KINDS.lock().unwrap().get_or_insert_with(HashMap::new).get(url).cloned();
    match known {
        Some(Kind::Stream) => from_feed(url),
        Some(Kind::Snap) => from_snap(url),
        Some(Kind::Bad(at, why)) if at.elapsed() < Duration::from_secs(20) => Err(why),
        _ => {
            let bad = |why: String| {
                note(url, Kind::Bad(Instant::now(), why.clone()));
                Err(why)
            };
            let resp = match open_url(url, 8) {
                Ok(r) => r,
                Err(e) => return bad(e),
            };
            let ctype = resp.content_type().to_ascii_lowercase();
            if ctype.starts_with("multipart/") {
                drop(resp);
                note(url, Kind::Stream);
                return from_feed(url);
            }
            if ctype.starts_with("text/") || ctype.contains("json") {
                return bad("That address answers, but not with a picture.".into());
            }
            let mut b = Vec::new();
            if resp.into_reader().take(16 << 20).read_to_end(&mut b).is_err() || !is_picture(&b) {
                return bad("That address answers, but not with a picture.".into());
            }
            note(url, Kind::Snap);
            Ok(b)
        }
    }
}

fn device_ok(d: &str) -> bool {
    d == "test" || (d.starts_with("/dev/video") && d[10..].chars().all(|c| c.is_ascii_digit()) && d.len() > 10)
}

/// One picture from the printer's camera (or the one set by hand): `{mime, data}`.
pub fn snap(c: &Cfg) -> R {
    let bytes = if device_ok(&c.cam) {
        from_feed(&c.cam)?
    } else if c.cam.starts_with("http://") || c.cam.starts_with("https://") {
        from_auto(&c.cam)?
    } else if !c.cam.is_empty() {
        return Err("That camera address is not one Fleet can open. Use an http address, or pick a USB camera.".into());
    } else {
        match driver(c)?.camera()? {
            Src::Bytes(b) => b,
            Src::Urls(urls) => {
                let mut got = Err("This printer has no camera set up. Add a camera address or a USB camera in the printer's settings in Fleet.".to_string());
                for u in &urls {
                    got = from_auto(u);
                    if got.is_ok() {
                        break;
                    }
                }
                // several places were tried and none has a camera: say that, not the last place's fault
                if urls.len() > 1 && got.is_err() {
                    got = Err("No camera was found on this printer. Add a camera address or a USB camera in the printer's settings in Fleet.".into());
                }
                got?
            }
        }
    };
    let mime = if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if is_picture(&bytes) {
        "image/png"
    } else {
        return Err("The camera did not answer with a picture.".into());
    };
    Ok(json!({"mime": mime, "data": B64.encode(bytes)}))
}

/// The cameras plugged into this machine: `[{dev, name}]` (Linux only; elsewhere none).
pub fn list() -> Value {
    let mut out: Vec<(u32, Value)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/sys/class/video4linux") {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let Some(num) = n.strip_prefix("video").and_then(|x| x.parse::<u32>().ok()) else { continue };
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default().trim().to_string();
            // a camera shows up several times; only the first of each takes pictures
            if read("index") != "0" {
                continue;
            }
            out.push((num, json!({"dev": format!("/dev/{n}"), "name": read("name")})));
        }
    }
    out.sort_by_key(|x| x.0);
    json!({"cams": out.into_iter().map(|x| x.1).collect::<Vec<_>>()})
}

/// Turns an address a printer gives for its camera into one that works from here: a path becomes
/// an address on the printer, and "this machine" (as the printer sees it) becomes the printer.
pub fn absolute(url: &str, host: &str) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    if let Some(rest) = u.strip_prefix("http://").or_else(|| u.strip_prefix("https://")) {
        let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, "/".into()));
        let (h, port) = authority.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, p)| (h, format!(":{p}"))).unwrap_or((authority, String::new()));
        let h = if matches!(h, "127.0.0.1" | "localhost" | "0.0.0.0" | "[::1]") { host } else { h };
        return format!("http://{h}{port}{path}");
    }
    if u.starts_with("//") {
        return format!("http:{u}");
    }
    if u.starts_with('/') {
        return format!("http://{host}{u}");
    }
    if u.starts_with(':') {
        return format!("http://{host}{u}"); // ":8080/?action=stream"
    }
    format!("http://{host}/{u}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(body: &[u8], exif_thumb: bool) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8];
        if exif_thumb {
            // an APP1 block that itself holds a complete tiny JPEG
            let inner = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02, 0x11, 0x22, 0xFF, 0xD9];
            j.extend_from_slice(&[0xFF, 0xE1]);
            j.extend_from_slice(&((inner.len() + 2) as u16).to_be_bytes());
            j.extend_from_slice(&inner);
        }
        j.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x04, 0x01, 0x02]);
        j.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x03, 0x00]);
        j.extend_from_slice(body);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    #[test]
    fn cuts_a_stream_into_pictures() {
        let a = jpeg(&[1, 2, 0xFF, 0x00, 3, 0xFF, 0xD3, 4], false);
        let b = jpeg(&[9, 9, 9], true);
        let mut stream = b"--frame\r\nContent-Type: image/jpeg\r\n\r\n".to_vec();
        stream.extend_from_slice(&a);
        stream.extend_from_slice(b"\r\n--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 1\r\n\r\n");
        stream.extend_from_slice(&b);
        stream.extend_from_slice(b"\r\n--frame\r\n");
        // whatever the size of the pieces it arrives in, the same two pictures come out
        for piece in [1usize, 2, 3, 7, 64, 4096] {
            let mut got = Vec::new();
            let mut s = Split::default();
            for c in stream.chunks(piece) {
                s.push(c, &mut |j| got.push(j));
            }
            assert_eq!(got.len(), 2, "pieces of {piece}");
            assert_eq!(got[0], a, "pieces of {piece}");
            assert_eq!(got[1], b, "pieces of {piece}: a picture with a small picture inside it stays whole");
        }
    }

    #[test]
    fn camera_addresses() {
        assert_eq!(absolute("/webcam/?action=stream", "printer.local"), "http://printer.local/webcam/?action=stream");
        assert_eq!(absolute("http://127.0.0.1:8080/?action=snapshot", "10.0.0.5"), "http://10.0.0.5:8080/?action=snapshot");
        assert_eq!(absolute("http://localhost/webcam/snapshot", "10.0.0.5"), "http://10.0.0.5/webcam/snapshot");
        assert_eq!(absolute("http://10.0.0.9:3031/video", "10.0.0.5"), "http://10.0.0.9:3031/video");
        assert_eq!(absolute("webcam/stream", "p"), "http://p/webcam/stream");
        assert_eq!(absolute(":8080/?action=stream", "p"), "http://p:8080/?action=stream");
        assert_eq!(absolute("", "p"), "");
        assert!(device_ok("/dev/video0") && device_ok("/dev/video12") && !device_ok("/dev/video") && !device_ok("/dev/video0; rm -rf") && !device_ok("/dev/sda"));
    }
}
