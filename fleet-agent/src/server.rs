//! The agent's network side: accepts paired Fleet apps and answers their requests.
use crate::{screen, sys};
use fleet_proto::{accept, Key, Msg, PORT};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc, Mutex},
};

enum Ctl {
    Msg(Msg),
    /// Pass pictures on from now on (or stop). `acks`: the app confirms every picture it gets.
    /// `first`: pictures to start with.
    Frames { from: Option<broadcast::Receiver<Arc<screen::Frame>>>, acks: bool, first: Vec<Arc<screen::Frame>> },
    /// The app got this many pictures.
    Ack(u32),
}

/// How many pictures may be on their way to an app that confirms them. Two keeps the link busy
/// without old pictures queueing up in front of new ones.
const IN_FLIGHT: u32 = 2;

/// Decides when pictures go out on one connection, so that what the app shows is as fresh as the
/// link allows. Only the newest picture of each monitor ever waits here; an older one that has
/// not left yet is dropped. With an app that confirms pictures, no more than IN_FLIGHT are on
/// their way at once: on a slow link that means fewer pictures per second, not pictures that
/// arrive late.
#[derive(Default)]
struct Pace {
    acks: bool,
    flying: u32,
    /// when a picture was last sent or confirmed
    moved: Option<Instant>,
    held: Vec<Arc<screen::Frame>>,
}

impl Pace {
    fn hold(&mut self, fr: Arc<screen::Frame>) {
        match self.held.iter_mut().find(|h| h.mon == fr.mon) {
            Some(h) => *h = fr,
            None => self.held.push(fr),
        }
    }

    fn confirmed(&mut self, n: u32) {
        self.flying = self.flying.saturating_sub(n);
        self.moved = Some(Instant::now());
    }

    /// The pictures to send now.
    fn ready(&mut self, now: Instant) -> Vec<Arc<screen::Frame>> {
        if self.held.is_empty() {
            return Vec::new();
        }
        if self.acks && self.flying >= IN_FLIGHT {
            // Nothing confirmed for a long time means the count is off (the app was reloaded,
            // say), not that the link is slow: start counting afresh instead of freezing.
            match self.moved {
                Some(t) if now.duration_since(t) < STUCK => return Vec::new(),
                _ => self.flying = 0,
            }
        }
        self.flying += self.held.len() as u32;
        self.moved = Some(now);
        std::mem::take(&mut self.held)
    }
}

const STUCK: Duration = Duration::from_secs(5);

struct Conn {
    ctl: mpsc::UnboundedSender<Ctl>,
    run: Mutex<Option<Arc<screen::Run>>>,
    /// The app has gone: input that is still waiting is not applied any more.
    gone: AtomicBool,
    /// Keys (true) and mouse buttons (false) the app is holding down right now.
    held: std::sync::Mutex<Vec<(bool, i32)>>,
    /// Forwarded TCP connections (SSH from the app): channel number -> bytes to write to the local socket.
    chans: std::sync::Mutex<HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>>,
    next_ch: AtomicU32,
}

pub async fn serve(key: Key) -> std::io::Result<()> {
    // FLEET_AGENT_PORT: another port, for trying an agent out next to the installed one
    // (a machine's settings in the app have "agent port" for that)
    let port = std::env::var("FLEET_AGENT_PORT").ok().and_then(|p| p.parse::<u16>().ok()).unwrap_or(PORT);
    let l = TcpListener::bind(("0.0.0.0", port)).await?;
    // files on their way to a printer stay in the agent's own folder, not in the shared temporary one
    fleet_printers::set_dir(crate::config_dir().join("printers"));
    eprintln!("fleet-agent {} listening on port {port}", env!("CARGO_PKG_VERSION"));
    loop {
        let (sock, peer) = l.accept().await?;
        tokio::spawn(async move {
            match accept(sock, &key, Duration::from_secs(8)).await {
                Ok((tx, rx)) => {
                    eprintln!("paired app connected from {peer}");
                    handle(tx, rx).await;
                    eprintln!("app {peer} disconnected");
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await, // slows down anyone guessing
            }
        });
    }
}

async fn handle(mut tx: fleet_proto::Sender, mut rx: fleet_proto::Receiver) {
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Ctl>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<(u32, String, Value)>();
    let conn = Arc::new(Conn { ctl: ctl_tx, run: Mutex::new(None), gone: AtomicBool::new(false), held: Default::default(), chans: Default::default(), next_ch: AtomicU32::new(1) });

    let writer = tokio::spawn(async move {
        let mut frames: Option<broadcast::Receiver<Arc<screen::Frame>>> = None;
        let mut pace = Pace::default();
        'link: loop {
            let next_frame = async {
                match frames.as_mut() {
                    Some(f) => Some(f.recv().await),
                    None => std::future::pending().await,
                }
            };
            // a picture that is being held back gets another look now and then, even if nothing else happens
            let waiting = !pace.held.is_empty();
            let look_again = async move {
                match waiting {
                    true => tokio::time::sleep(Duration::from_millis(500)).await,
                    false => std::future::pending().await,
                }
            };
            tokio::select! {
                c = ctl_rx.recv() => match c {
                    None => break,
                    Some(Ctl::Msg(m)) => { if tx.send(&m).await.is_err() { break; } }
                    Some(Ctl::Frames { from, acks, first }) => {
                        frames = from;
                        pace = Pace { acks, held: first, ..Default::default() };
                    }
                    Some(Ctl::Ack(n)) => pace.confirmed(n),
                },
                r = next_frame => match r {
                    Some(Ok(fr)) => {
                        pace.hold(fr);
                        // newer pictures that are waiting already replace it
                        while let Some(f) = frames.as_mut() {
                            match f.try_recv() {
                                Ok(fr) => pace.hold(fr),
                                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                                Err(_) => break,
                            }
                        }
                    }
                    Some(Err(broadcast::error::RecvError::Lagged(_))) => {}
                    _ => frames = None,
                },
                _ = look_again => {}
            }
            for fr in pace.ready(Instant::now()) {
                if tx.send(&Msg::Frame { mon: fr.mon, w: fr.w, h: fr.h, jpeg: fr.jpeg.clone() }).await.is_err() {
                    break 'link;
                }
            }
        }
    });

    // Mouse and keyboard: one at a time, in order. (Each as its own task could let a click
    // overtake the pointer move before it, or Enter overtake the text typed before it.)
    let conn2 = conn.clone();
    let mut input = tokio::spawn(async move {
        let mut next: Option<(u32, String, Value)> = None;
        loop {
            let (id, method, params) = match next.take() {
                Some(n) => n,
                None => match input_rx.recv().await {
                    Some(n) => n,
                    None => break,
                },
            };
            if conn2.gone.load(Ordering::Relaxed) {
                break;
            }
            // pointer positions that queued up (the link stalled for a moment): only the last one matters
            if method == "in.move" && id == 0 {
                if let Ok(n) = input_rx.try_recv() {
                    let newer_move = n.1 == "in.move";
                    next = Some(n);
                    if newer_move {
                        continue;
                    }
                }
            }
            let r = call(&method, &params, &conn2).await;
            if id != 0 {
                let _ = conn2.ctl.send(Ctl::Msg(Msg::Res { id, result: r }));
            }
        }
    });

    while let Ok(m) = rx.recv().await {
        match &m {
            Msg::Data { ch, data } => {
                if let Some(w) = conn.chans.lock().unwrap().get(ch) {
                    let _ = w.send(data.clone());
                }
                continue;
            }
            Msg::Close { ch } => {
                conn.chans.lock().unwrap().remove(ch);
                continue;
            }
            _ => {}
        }
        if let Msg::Req { id, method, params } = m {
            if method == "screen.ack" {
                let _ = conn.ctl.send(Ctl::Ack(params["n"].as_u64().unwrap_or(1) as u32));
                continue;
            }
            if method.starts_with("in.") {
                let _ = input_tx.send((id, method, params));
                continue;
            }
            let conn = conn.clone();
            tokio::spawn(async move {
                let r = call(&method, &params, &conn).await;
                if id != 0 {
                    let _ = conn.ctl.send(Ctl::Msg(Msg::Res { id, result: r }));
                }
            });
        }
    }
    conn.chans.lock().unwrap().clear();
    // The input task finishes the event it is in the middle of (cut off between a key's press and
    // its release, the key would stay down) and drops what is still waiting.
    conn.gone.store(true, Ordering::Relaxed);
    drop(input_tx);
    if tokio::time::timeout(Duration::from_secs(3), &mut input).await.is_err() {
        input.abort();
    }
    if let Some(run) = conn.run.lock().await.take() {
        let_go(&conn, &run).await;
        screen::release(&run).await;
    }
    writer.abort();
}

/// Releases whatever the app left pressed. An app that goes away between a press and its release
/// (the link dropped, the phone slept) must not leave a key down: the desktop would repeat it.
async fn let_go(conn: &Conn, run: &screen::Run) {
    let held: Vec<(bool, i32)> = std::mem::take(&mut *conn.held.lock().unwrap());
    for (key, code) in held {
        match key {
            true => run.key(code, false).await,
            false => run.button(code, false).await,
        }
    }
}

/// Shift, Ctrl, Alt, Super and their relatives (X11 keysyms): the keys that are held while others are pressed.
fn is_modifier(sym: i32) -> bool {
    matches!(sym, 0xffe1..=0xffee | 0xff7e | 0xfe03)
}

fn note_held(conn: &Conn, key: bool, code: i32, down: bool) {
    let mut h = conn.held.lock().unwrap();
    h.retain(|x| *x != (key, code));
    if down {
        h.push((key, code));
    }
}

fn screen_info(r: &screen::Run) -> Value {
    let (w, h) = r.size();
    // "acks": this agent paces pictures by the app's confirmations (screen.ack) when asked to
    json!({"w": w, "h": h, "view": r.view(), "acks": true, "mons": r.mons.iter().map(|m| json!({"x": m.x, "y": m.y, "w": m.w, "h": m.h})).collect::<Vec<_>>()})
}

fn screen_opts(p: &Value) -> (u32, u32, u32) {
    (p["maxw"].as_u64().unwrap_or(1280) as u32, p["fps"].as_u64().unwrap_or(15) as u32, p["quality"].as_u64().unwrap_or(55) as u32)
}

async fn call(method: &str, p: &Value, conn: &Arc<Conn>) -> Result<Value, String> {
    match method {
        "tcp.open" => tcp_open(p, conn).await,
        "hello" => Ok(json!({"name": sys::hostname(), "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id()})),
        // this machine's Tailscale address ("" if Tailscale is not running), so the app can set up
        // "away from home" by asking, without a new code being scanned
        "tailscale" => Ok(json!({"ip": tokio::task::spawn_blocking(crate::qr::tailscale_ip).await.ok().flatten().unwrap_or_default()})),
        "stats" => sys::stats().await,
        "procs" => sys::procs().await,
        "proc.kill" => sys::kill(p),
        "fs.list" => sys::fs_list(p),
        "fs.read" => sys::fs_read(p),
        "fs.write" => sys::fs_write(p),
        "fs.mkdir" | "fs.rm" | "fs.rename" => sys::fs_op(method, p),
        "audio.get" => sys::audio_get().await,
        "audio.set" => sys::audio_set(p).await,
        "brightness.get" => sys::brightness_get().await,
        "brightness.set" => sys::brightness_set(p).await,
        "media.get" => sys::media_get().await,
        "media.cmd" => sys::media_cmd(p).await,
        "awake.get" => sys::awake_get(),
        "awake.set" => sys::awake_set(p["on"].as_bool().unwrap_or(false)).await,
        "power.can" => sys::power_can().await,
        "power" => sys::power(p["action"].as_str().unwrap_or("")).await,
        // a 3D printer on this machine's network, or a camera plugged into this machine, on behalf of an app that
        // cannot reach it itself (a phone away from home). The work is in the fleet-printers crate, and it waits.
        "printer.call" => {
            let (cfg, m, params) = (p["cfg"].clone(), p["method"].as_str().unwrap_or("").to_string(), p["params"].clone());
            tokio::task::spawn_blocking(move || fleet_printers::call(&cfg, &m, &params)).await.map_err(|e| e.to_string())?
        }

        "screen.start" => {
            let mut g = conn.run.lock().await;
            // the capture ended on the machine (sharing was stopped there, or its picture pipeline died): start over
            if g.as_ref().map(|r| r.is_dead()).unwrap_or(false) {
                if let Some(old) = g.take() {
                    let _ = conn.ctl.send(Ctl::Frames { from: None, acks: false, first: Vec::new() });
                    screen::release(&old).await;
                }
            }
            if g.is_none() {
                let (w, f, q) = screen_opts(p);
                *g = Some(screen::acquire(w, f, q).await?);
            }
            // every start begins the picture stream afresh, also when the screen was shared already
            // (the app's page may have been reloaded and lost count of what it got)
            let run = g.as_ref().unwrap();
            let _ = conn.ctl.send(Ctl::Frames { from: Some(run.frames.subscribe()), acks: p["ack"].as_bool().unwrap_or(false), first: run.latest() });
            Ok(screen_info(run))
        }
        "screen.view" => {
            let run = conn.run.lock().await.clone().ok_or("Start the screen first")?;
            let mon = p["mon"].as_u64().map(|m| m as usize);
            let params = if p["maxw"].is_null() { None } else { Some(screen_opts(p)) };
            run.set_view(mon, params).await?;
            Ok(screen_info(&run))
        }
        "screen.forget" => {
            screen::forget();
            Ok(json!(true))
        }
        "screen.stop" => {
            if let Some(run) = conn.run.lock().await.take() {
                let _ = conn.ctl.send(Ctl::Frames { from: None, acks: false, first: Vec::new() });
                let_go(conn, &run).await;
                screen::release(&run).await;
            }
            Ok(json!(true))
        }
        m if m.starts_with("in.") => {
            let run = conn.run.lock().await.clone().ok_or("Start the screen first")?;
            match m {
                "in.move" => run.pointer_to(p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0)).await,
                "in.btn" => {
                    let (b, down) = (p["b"].as_i64().unwrap_or(272) as i32, p["down"].as_bool().unwrap_or(true));
                    note_held(conn, false, b, down);
                    run.button(b, down).await
                }
                "in.scroll" => run.scroll(p["dx"].as_f64().unwrap_or(0.0), p["dy"].as_f64().unwrap_or(0.0)).await,
                "in.key" => {
                    let (sym, down) = (p["sym"].as_i64().unwrap_or(0) as i32, p["down"].as_bool().unwrap_or(true));
                    if is_modifier(sym) {
                        note_held(conn, true, sym, down);
                        run.key(sym, down).await
                    } else if down {
                        // The app holds only Shift, Ctrl, Alt and Super; every other key it taps. So
                        // press and release in one go, and do not depend on the app's own "released"
                        // getting here in time: a key left down is repeated by the desktop until its
                        // release comes, and on a slow link one press became a row of characters.
                        run.key(sym, true).await;
                        run.key(sym, false).await
                    }
                }
                "in.text" => {
                    for ch in p["text"].as_str().unwrap_or("").chars() {
                        if conn.gone.load(Ordering::Relaxed) {
                            break; // the app left in the middle of a long text
                        }
                        let sym: i32 = match ch {
                            '\n' => 0xff0d,
                            '\t' => 0xff09,
                            c if (c as u32) >= 0x20 && (c as u32) < 0x7f => c as i32,
                            c => 0x0100_0000 + c as i32,
                        };
                        run.key(sym, true).await;
                        run.key(sym, false).await;
                        tokio::time::sleep(Duration::from_millis(4)).await;
                    }
                }
                _ => return Err("unknown input".into()),
            }
            Ok(json!(true))
        }
        _ => Err(format!("unknown request {method}")),
    }
}

/// Opens a connection to a port on this machine (normally sshd) and relays it to the app, so the terminal
/// works through the same encrypted link as everything else.
async fn tcp_open(p: &Value, conn: &Arc<Conn>) -> Result<Value, String> {
    let port = p["port"].as_u64().filter(|&x| x > 0 && x < 65536).ok_or("port missing")? as u16;
    if conn.chans.lock().unwrap().len() >= 16 {
        return Err("Too many open connections".into());
    }
    let sock = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| {
        if cfg!(windows) {
            format!("Nothing is listening on port {port} on this PC. For the terminal, turn on OpenSSH Server in Windows Settings (System, Optional features).")
        } else {
            format!("Nothing is listening on port {port} on this machine. Is SSH turned on?")
        }
    })?;
    let _ = sock.set_nodelay(true);
    let (mut rd, mut wr) = sock.into_split();
    let ch = conn.next_ch.fetch_add(1, Ordering::Relaxed);
    let (wtx, mut wrx) = mpsc::unbounded_channel::<Vec<u8>>();
    conn.chans.lock().unwrap().insert(ch, wtx);
    tokio::spawn(async move {
        while let Some(d) = wrx.recv().await {
            if wr.write_all(&d).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });
    let c = conn.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if c.ctl.send(Ctl::Msg(Msg::Data { ch, data: buf[..n].to_vec() })).is_err() {
                        return;
                    }
                }
            }
        }
        c.chans.lock().unwrap().remove(&ch);
        let _ = c.ctl.send(Ctl::Msg(Msg::Close { ch }));
    });
    Ok(json!({ "ch": ch }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(mon: u8, n: u8) -> Arc<screen::Frame> {
        Arc::new(screen::Frame { mon, w: 1, h: 1, jpeg: vec![n] })
    }

    #[test]
    fn an_app_that_does_not_confirm_gets_every_newest_picture() {
        let mut p = Pace::default();
        let t = Instant::now();
        for n in 0..10 {
            p.hold(pic(0, n));
            assert_eq!(p.ready(t).iter().map(|f| f.jpeg[0]).collect::<Vec<_>>(), vec![n]);
        }
    }

    #[test]
    fn only_the_newest_picture_of_each_monitor_waits() {
        let mut p = Pace::default();
        p.hold(pic(0, 1));
        p.hold(pic(1, 2));
        p.hold(pic(0, 3));
        let out = p.ready(Instant::now());
        assert_eq!(out.iter().map(|f| (f.mon, f.jpeg[0])).collect::<Vec<_>>(), vec![(0, 3), (1, 2)]);
        assert!(p.ready(Instant::now()).is_empty());
    }

    #[test]
    fn no_more_than_two_on_their_way_until_confirmed() {
        let mut p = Pace { acks: true, ..Default::default() };
        let t = Instant::now();
        p.hold(pic(0, 1));
        assert_eq!(p.ready(t).len(), 1);
        p.hold(pic(0, 2));
        assert_eq!(p.ready(t).len(), 1);
        // two are on their way: the next ones wait, and only the newest of them is kept
        p.hold(pic(0, 3));
        assert!(p.ready(t).is_empty());
        p.hold(pic(0, 4));
        assert!(p.ready(t + Duration::from_secs(1)).is_empty());
        p.confirmed(1);
        let out = p.ready(Instant::now());
        assert_eq!(out.iter().map(|f| f.jpeg[0]).collect::<Vec<_>>(), vec![4]);
        p.hold(pic(0, 5));
        assert!(p.ready(Instant::now()).is_empty());
    }

    #[test]
    fn only_the_holding_keys_count_as_modifiers() {
        for sym in [0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe9, 0xffea, 0xffeb, 0xffec, 0xffe7, 0xffe8, 0xff7e] {
            assert!(is_modifier(sym), "{sym:#x}");
        }
        for sym in [0x61, 0x20, 0xff0d, 0xff08, 0xff1b, 0xff51, 0xffff, 0xffbe, 0x0100_00e9] {
            assert!(!is_modifier(sym), "{sym:#x}");
        }
    }

    #[test]
    fn a_lost_count_does_not_freeze_the_picture() {
        let mut p = Pace { acks: true, ..Default::default() };
        let t = Instant::now();
        for n in 0..2 {
            p.hold(pic(0, n));
            assert_eq!(p.ready(t).len(), 1);
        }
        p.hold(pic(0, 9));
        assert!(p.ready(t + STUCK - Duration::from_millis(1)).is_empty());
        assert_eq!(p.ready(t + STUCK).len(), 1);
    }
}
