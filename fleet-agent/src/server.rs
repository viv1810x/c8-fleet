//! The agent's network side: accepts paired Fleet apps and answers their requests.
use crate::{screen, sys};
use fleet_proto::{accept, Key, Msg, PORT};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch, Mutex},
};

enum Ctl {
    Msg(Msg),
    Frames(Option<watch::Receiver<Option<Arc<screen::Frame>>>>),
}

struct Conn {
    ctl: mpsc::UnboundedSender<Ctl>,
    run: Mutex<Option<Arc<screen::Run>>>,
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
    let conn = Arc::new(Conn { ctl: ctl_tx, run: Mutex::new(None) });

    let writer = tokio::spawn(async move {
        let mut frames: Option<watch::Receiver<Option<Arc<screen::Frame>>>> = None;
        loop {
            let next_frame = async {
                match frames.as_mut() {
                    Some(f) => f.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                c = ctl_rx.recv() => match c {
                    None => break,
                    Some(Ctl::Msg(m)) => { if tx.send(&m).await.is_err() { break; } }
                    Some(Ctl::Frames(f)) => frames = f,
                },
                ok = next_frame => {
                    if !ok { frames = None; continue; }
                    let fr = frames.as_mut().and_then(|f| f.borrow_and_update().clone());
                    if let Some(fr) = fr {
                        if tx.send(&Msg::Frame { w: fr.w, h: fr.h, jpeg: fr.jpeg.clone() }).await.is_err() { break; }
                    }
                }
            }
        }
    });

    while let Ok(m) = rx.recv().await {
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
    if conn.run.lock().await.take().is_some() {
        screen::release().await;
    }
    writer.abort();
}

fn screen_opts(p: &Value) -> (u32, u32, u32) {
    (p["maxw"].as_u64().unwrap_or(1280) as u32, p["fps"].as_u64().unwrap_or(15) as u32, p["quality"].as_u64().unwrap_or(55) as u32)
}

async fn call(method: &str, p: &Value, conn: &Arc<Conn>) -> Result<Value, String> {
    match method {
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
                let _ = conn.ctl.send(Ctl::Frames(Some(run.frames.clone())));
                *g = Some(run);
            }
            let (w, h) = g.as_ref().map(|r| r.size()).unwrap_or((0, 0));
            Ok(json!({"w": w, "h": h}))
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
