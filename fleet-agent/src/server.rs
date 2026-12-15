//! The agent's network side: accepts paired Fleet apps and answers their requests.
use crate::{screen, sys};
use fleet_proto::{accept, Key, Msg, PORT};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc, Mutex},
};

enum Ctl {
    Msg(Msg),
    Frames(Option<broadcast::Receiver<Arc<screen::Frame>>>),
}

struct Conn {
    ctl: mpsc::UnboundedSender<Ctl>,
    run: Mutex<Option<Arc<screen::Run>>>,
    /// Forwarded TCP connections (SSH from the app): channel number -> bytes to write to the local socket.
    chans: std::sync::Mutex<HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>>,
    next_ch: AtomicU32,
}

/// Loopback-only WebSocket door for the Cloudflare Tunnel (see tunnel.rs). Same handshake, same key.
async fn serve_ws(key: Key) {
    let l = match TcpListener::bind(("127.0.0.1", crate::tunnel::WS_PORT)).await {
        Ok(l) => l,
        Err(e) => return eprintln!("tunnel listener not started: {e}"),
    };
    loop {
        let Ok((sock, _)) = l.accept().await else { continue };
        tokio::spawn(async move {
            match fleet_proto::accept_ws(sock, &key, Duration::from_secs(10)).await {
                Ok((tx, rx)) => {
                    eprintln!("paired app connected through the tunnel");
                    handle(tx, rx).await;
                    eprintln!("tunnel app disconnected");
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        });
    }
}

pub async fn serve(key: Key) -> std::io::Result<()> {
    let l = TcpListener::bind(("0.0.0.0", PORT)).await?;
    tokio::spawn(serve_ws(key));
    tokio::spawn(crate::tunnel::supervise());
    tokio::spawn(crate::relay::supervise(key));
    eprintln!("fleet-agent {} listening on port {PORT}", env!("CARGO_PKG_VERSION"));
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

pub async fn handle(mut tx: fleet_proto::Sender, mut rx: fleet_proto::Receiver) {
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Ctl>();
    let conn = Arc::new(Conn { ctl: ctl_tx, run: Mutex::new(None), chans: Default::default(), next_ch: AtomicU32::new(1) });

    let writer = tokio::spawn(async move {
        let mut frames: Option<broadcast::Receiver<Arc<screen::Frame>>> = None;
        loop {
            let next_frame = async {
                match frames.as_mut() {
                    Some(f) => Some(f.recv().await),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                c = ctl_rx.recv() => match c {
                    None => break,
                    Some(Ctl::Msg(m)) => { if tx.send(&m).await.is_err() { break; } }
                    Some(Ctl::Frames(f)) => frames = f,
                },
                r = next_frame => match r {
                    Some(Ok(fr)) => { if tx.send(&Msg::Frame { mon: fr.mon, w: fr.w, h: fr.h, jpeg: fr.jpeg.clone() }).await.is_err() { break; } }
                    Some(Err(broadcast::error::RecvError::Lagged(_))) => {} // a slow link skips pictures
                    _ => frames = None,
                },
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
    if conn.run.lock().await.take().is_some() {
        screen::release().await;
    }
    writer.abort();
}

fn screen_info(r: &screen::Run) -> Value {
    let (w, h) = r.size();
    json!({"w": w, "h": h, "view": r.view(), "mons": r.mons.iter().map(|m| json!({"x": m.x, "y": m.y, "w": m.w, "h": m.h})).collect::<Vec<_>>()})
}

fn screen_opts(p: &Value) -> (u32, u32, u32) {
    (p["maxw"].as_u64().unwrap_or(1280) as u32, p["fps"].as_u64().unwrap_or(15) as u32, p["quality"].as_u64().unwrap_or(55) as u32)
}

async fn call(method: &str, p: &Value, conn: &Arc<Conn>) -> Result<Value, String> {
    match method {
        "tcp.open" => tcp_open(p, conn).await,
        "hello" => Ok(json!({"name": sys::hostname(), "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id()})),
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

        "screen.start" => {
            let mut g = conn.run.lock().await;
            if g.is_none() {
                let (w, f, q) = screen_opts(p);
                let run = screen::acquire(w, f, q).await?;
                let _ = conn.ctl.send(Ctl::Frames(Some(run.frames.subscribe())));
                for fr in run.latest() {
                    let _ = conn.ctl.send(Ctl::Msg(Msg::Frame { mon: fr.mon, w: fr.w, h: fr.h, jpeg: fr.jpeg.clone() }));
                }
                *g = Some(run);
            }
            Ok(screen_info(g.as_ref().unwrap()))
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
            if conn.run.lock().await.take().is_some() {
                let _ = conn.ctl.send(Ctl::Frames(None));
                screen::release().await;
            }
            Ok(json!(true))
        }
        m if m.starts_with("in.") => {
            let run = conn.run.lock().await.clone().ok_or("Start the screen first")?;
            match m {
                "in.move" => run.pointer_to(p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0)).await,
                "in.btn" => run.button(p["b"].as_i64().unwrap_or(272) as i32, p["down"].as_bool().unwrap_or(true)).await,
                "in.scroll" => run.scroll(p["dx"].as_f64().unwrap_or(0.0), p["dy"].as_f64().unwrap_or(0.0)).await,
                "in.key" => run.key(p["sym"].as_i64().unwrap_or(0) as i32, p["down"].as_bool().unwrap_or(true)).await,
                "in.text" => {
                    for ch in p["text"].as_str().unwrap_or("").chars() {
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
/// works through the same encrypted link as everything else, from anywhere.
async fn tcp_open(p: &Value, conn: &Arc<Conn>) -> Result<Value, String> {
    let port = p["port"].as_u64().filter(|&x| x > 0 && x < 65536).ok_or("port missing")? as u16;
    if conn.chans.lock().unwrap().len() >= 16 {
        return Err("Too many open connections".into());
    }
    let sock = TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| format!("Nothing is listening on port {port} on this machine. Is SSH turned on?"))?;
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
