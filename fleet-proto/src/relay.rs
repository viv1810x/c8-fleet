//! Remote access through the Fleet relay (a small Cloudflare Worker, see `relay-worker/`).
//!
//! Neither side opens a port. The agent keeps one control WebSocket open to the relay at `/a/<id>`. When an
//! app connects to `/c/<id>`, the relay tells the agent (`{"s":"<session>"}`), the agent opens a data
//! WebSocket to `/a/<id>/<session>`, and the relay pipes the two together. On top of that pipe the app and
//! agent run the normal Noise handshake with the pairing key, so the relay only ever carries ciphertext.
//! `<id>` is derived from the pairing key, so it cannot be guessed by someone who does not hold the key.
use crate::{accept_stream, connect_ws, err, wsio::WsIo, Key, Receiver, Sender};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{future::Future, io, time::Duration};
use tokio_tungstenite::{connect_async, tungstenite::Message};

fn base(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if let Some(r) = u.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = u.strip_prefix("http://") {
        format!("ws://{r}")
    } else if u.starts_with("ws://") || u.starts_with("wss://") {
        u.to_string()
    } else {
        format!("wss://{u}")
    }
}

/// App side: connects to the agent that owns `key` through the relay at `url`.
pub async fn connect_relay(url: &str, key: &Key, timeout: Duration) -> io::Result<(Sender, Receiver)> {
    connect_ws(&format!("{}/c/{}", base(url), crate::relay_id(key)), key, timeout).await
}

/// Agent side: stays connected to the relay and hands every new app session to `on_session`.
/// Returns an error when the control connection drops, so the caller can reconnect after a pause.
pub async fn serve_relay<F, Fut>(url: &str, key: Key, on_session: F) -> io::Result<()>
where
    F: Fn(Sender, Receiver) -> Fut + Send + Sync + Clone + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let base = base(url);
    let id = crate::relay_id(&key);
    let (ctl, _) = tokio::time::timeout(Duration::from_secs(15), connect_async(format!("{base}/a/{id}")))
        .await
        .map_err(|_| err("relay connection timed out"))?
        .map_err(err)?;
    let (mut sink, mut stream) = ctl.split();
    let mut tick = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            _ = tick.tick() => sink.send(Message::text("ping")).await.map_err(err)?,
            m = stream.next() => match m {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return Err(err("relay connection closed")),
                Some(Ok(Message::Text(t))) => {
                    let sid = serde_json::from_str::<Value>(t.as_str()).ok().and_then(|v| v["s"].as_str().map(str::to_string));
                    if let Some(sid) = sid.filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                        let (url, f) = (format!("{base}/a/{id}/{sid}"), on_session.clone());
                        tokio::spawn(async move {
                            let Ok(Ok((ws, _))) = tokio::time::timeout(Duration::from_secs(15), connect_async(url)).await else { return };
                            if let Ok((tx, rx)) = accept_stream(WsIo::new(ws), &key, Duration::from_secs(12)).await {
                                f(tx, rx).await;
                            }
                        });
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}
