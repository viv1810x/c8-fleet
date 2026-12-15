//! A tiny local stand-in for the Cloudflare Worker in `relay-worker/`, speaking the same protocol, for testing.
//!   cargo run --example mock_relay --features tls -- 127.0.0.1:47900
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, sync::Arc};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, Mutex},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{handshake::server::{Request, Response}, Message},
    WebSocketStream,
};

type Ws = WebSocketStream<TcpStream>;
#[derive(Default)]
struct State {
    ctl: HashMap<String, mpsc::UnboundedSender<String>>,
    waiting: HashMap<String, oneshot::Sender<Ws>>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let addr = std::env::args().nth(1).unwrap_or("127.0.0.1:47900".into());
    let l = TcpListener::bind(&addr).await.unwrap();
    println!("mock relay on ws://{addr}");
    let st = Arc::new(Mutex::new(State::default()));
    let mut n = 0u64;
    loop {
        let (sock, _) = l.accept().await.unwrap();
        n += 1;
        let (st, n) = (st.clone(), n);
        tokio::spawn(async move {
            let mut path = String::new();
            let p = &mut path;
            let Ok(ws) = accept_hdr_async(sock, |req: &Request, resp: Response| {
                *p = req.uri().path().to_string();
                Ok(resp)
            })
            .await
            else {
                return;
            };
            let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
            match parts.as_slice() {
                ["a", id] => control(ws, id.to_string(), st).await,
                ["c", id] => client(ws, id.to_string(), format!("{n:016x}"), st).await,
                ["a", id, sid] => {
                    if let Some(w) = st.lock().await.waiting.remove(&format!("{id}/{sid}")) {
                        let _ = w.send(ws);
                    }
                }
                _ => {}
            }
        });
    }
}

async fn control(ws: Ws, id: String, st: Arc<Mutex<State>>) {
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    st.lock().await.ctl.insert(id.clone(), tx);
    println!("agent {} connected", &id[..8]);
    loop {
        tokio::select! {
            Some(m) = rx.recv() => { if sink.send(Message::text(m)).await.is_err() { break; } }
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) if t.as_str() == "ping" => { let _ = sink.send(Message::text("pong")).await; }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            }
        }
    }
    st.lock().await.ctl.remove(&id);
}

async fn client(mut ws: Ws, id: String, sid: String, st: Arc<Mutex<State>>) {
    let (tx, rx) = oneshot::channel();
    let ctl = {
        let mut g = st.lock().await;
        let c = g.ctl.get(&id).cloned();
        if c.is_some() {
            g.waiting.insert(format!("{id}/{sid}"), tx);
        }
        c
    };
    let Some(ctl) = ctl else {
        let _ = ws.close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame { code: 1013.into(), reason: "That machine is offline".into() })).await;
        return;
    };
    let _ = ctl.send(format!("{{\"s\":\"{sid}\"}}"));
    let Ok(Ok(agent)) = tokio::time::timeout(std::time::Duration::from_secs(15), rx).await else { return };
    let (mut cs, mut cr) = ws.split();
    let (mut as_, mut ar) = agent.split();
    let up = async { while let Some(Ok(m)) = cr.next().await { if m.is_close() || as_.send(m).await.is_err() { break; } } };
    let down = async { while let Some(Ok(m)) = ar.next().await { if m.is_close() || cs.send(m).await.is_err() { break; } } };
    tokio::select! { _ = up => {}, _ = down => {} }
}
