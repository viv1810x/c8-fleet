//! Fleet wire protocol.
//!
//! A TCP connection is secured with a Noise handshake (`NNpsk0`, ChaChaPoly, BLAKE2s). Both sides know a
//! 32-byte pre-shared key that the Fleet app gets by scanning the QR code the agent shows, so only a paired
//! app can complete the handshake, and everything after it is encrypted and authenticated.
//!
//! Application messages are split into <= 60 000 byte segments (a Noise message holds at most 65 535 bytes),
//! each sent as `[u16 length][ciphertext]`. The first plaintext byte of a segment says whether more follow.
use serde_json::{json, Value};
use snow::{Builder, StatelessTransportState};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

type BoxW = Box<dyn AsyncWrite + Send + Unpin>;
type BoxR = Box<dyn AsyncRead + Send + Unpin>;

pub const PORT: u16 = 47801;
const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const SEGMENT: usize = 60_000;
const MAX_MESSAGE: usize = 96 * 1024 * 1024;

pub type Key = [u8; 32];

#[derive(Debug, Clone)]
pub enum Msg {
    /// App -> agent. `id` 0 means "no answer wanted".
    Req { id: u32, method: String, params: Value },
    /// Agent -> app.
    Res { id: u32, result: Result<Value, String> },
    /// Agent -> app, unsolicited.
    Event { name: String, data: Value },
    /// Agent -> app: one JPEG picture of the screen.
    Frame { mon: u8, w: u16, h: u16, jpeg: Vec<u8> },
    /// Both ways: bytes of a forwarded TCP connection (for SSH) opened with the `tcp.open` request.
    Data { ch: u32, data: Vec<u8> },
    /// Both ways: that forwarded connection ended.
    Close { ch: u32 },
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Msg::Req { id, method, params } => tagged(1, json!({"i": id, "m": method, "p": params})),
            Msg::Res { id, result } => tagged(
                2,
                match result {
                    Ok(v) => json!({"i": id, "ok": v}),
                    Err(e) => json!({"i": id, "err": e}),
                },
            ),
            Msg::Event { name, data } => tagged(3, json!({"n": name, "d": data})),
            Msg::Data { ch, data } => {
                let mut v = Vec::with_capacity(5 + data.len());
                v.push(5);
                v.extend_from_slice(&ch.to_be_bytes());
                v.extend_from_slice(data);
                v
            }
            Msg::Close { ch } => {
                let mut v = vec![6];
                v.extend_from_slice(&ch.to_be_bytes());
                v
            }
            Msg::Frame { mon, w, h, jpeg } => {
                let mut v = Vec::with_capacity(6 + jpeg.len());
                v.push(7);
                v.push(*mon);
                v.extend_from_slice(&w.to_be_bytes());
                v.extend_from_slice(&h.to_be_bytes());
                v.extend_from_slice(jpeg);
                v
            }
        }
    }

    pub fn decode(b: &[u8]) -> Result<Msg, String> {
        let (&kind, rest) = b.split_first().ok_or("empty message")?;
        if kind == 7 {
            if rest.len() < 5 {
                return Err("short frame".into());
            }
            return Ok(Msg::Frame {
                mon: rest[0],
                w: u16::from_be_bytes([rest[1], rest[2]]),
                h: u16::from_be_bytes([rest[3], rest[4]]),
                jpeg: rest[5..].to_vec(),
            });
        }
        if kind == 4 {
            if rest.len() < 4 {
                return Err("short frame".into());
            }
            return Ok(Msg::Frame {
                mon: 0,
                w: u16::from_be_bytes([rest[0], rest[1]]),
                h: u16::from_be_bytes([rest[2], rest[3]]),
                jpeg: rest[4..].to_vec(),
            });
        }
        if kind == 5 || kind == 6 {
            if rest.len() < 4 {
                return Err("short channel message".into());
            }
            let ch = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
            return Ok(if kind == 5 { Msg::Data { ch, data: rest[4..].to_vec() } } else { Msg::Close { ch } });
        }
        let j: Value = serde_json::from_slice(rest).map_err(|e| e.to_string())?;
        let id = j["i"].as_u64().unwrap_or(0) as u32;
        match kind {
            1 => Ok(Msg::Req {
                id,
                method: j["m"].as_str().unwrap_or("").to_string(),
                params: j.get("p").cloned().unwrap_or(Value::Null),
            }),
            2 => Ok(Msg::Res {
                id,
                result: match j.get("err").and_then(|e| e.as_str()) {
                    Some(e) => Err(e.to_string()),
                    None => Ok(j.get("ok").cloned().unwrap_or(Value::Null)),
                },
            }),
            3 => Ok(Msg::Event { name: j["n"].as_str().unwrap_or("").to_string(), data: j.get("d").cloned().unwrap_or(Value::Null) }),
            k => Err(format!("unknown message kind {k}")),
        }
    }
}

fn tagged(kind: u8, v: Value) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(v.to_string().as_bytes());
    out
}

fn err(e: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.to_string())
}

pub struct Sender {
    w: BoxW,
    st: Arc<StatelessTransportState>,
    nonce: u64,
}

pub struct Receiver {
    r: BoxR,
    st: Arc<StatelessTransportState>,
    nonce: u64,
}

impl Sender {
    pub async fn send(&mut self, m: &Msg) -> io::Result<()> {
        self.send_all(std::slice::from_ref(m)).await
    }

    /// Several messages in one write: they leave together and arrive together, in this order.
    /// (A key's press and its release, say: sent apart, a slow link could hold the release back.)
    pub async fn send_all(&mut self, msgs: &[Msg]) -> io::Result<()> {
        let mut wire = Vec::new();
        for m in msgs {
            self.seal(m, &mut wire)?;
        }
        self.w.write_all(&wire).await?;
        self.w.flush().await
    }

    fn seal(&mut self, m: &Msg, wire: &mut Vec<u8>) -> io::Result<()> {
        let plain = m.encode();
        wire.reserve(plain.len() + 64);
        let mut chunks: Vec<&[u8]> = plain.chunks(SEGMENT).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let n = chunks.len();
        for (i, c) in chunks.into_iter().enumerate() {
            let mut seg = Vec::with_capacity(c.len() + 1);
            seg.push(if i + 1 == n { 0 } else { 1 });
            seg.extend_from_slice(c);
            let mut out = vec![0u8; seg.len() + 16];
            let len = self.st.write_message(self.nonce, &seg, &mut out).map_err(err)?;
            self.nonce += 1;
            wire.extend_from_slice(&(len as u16).to_be_bytes());
            wire.extend_from_slice(&out[..len]);
        }
        Ok(())
    }
}

impl Receiver {
    pub async fn recv(&mut self) -> io::Result<Msg> {
        let mut acc: Vec<u8> = Vec::new();
        loop {
            let mut lb = [0u8; 2];
            self.r.read_exact(&mut lb).await?;
            let len = u16::from_be_bytes(lb) as usize;
            let mut ct = vec![0u8; len];
            self.r.read_exact(&mut ct).await?;
            let mut pt = vec![0u8; len];
            let n = self.st.read_message(self.nonce, &ct, &mut pt).map_err(|_| err("decryption failed"))?;
            self.nonce += 1;
            if n == 0 {
                return Err(err("empty segment"));
            }
            acc.extend_from_slice(&pt[1..n]);
            if acc.len() > MAX_MESSAGE {
                return Err(err("message too large"));
            }
            if pt[0] == 0 {
                break;
            }
        }
        Msg::decode(&acc).map_err(err)
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, b: &[u8]) -> io::Result<()> {
    let mut v = (b.len() as u16).to_be_bytes().to_vec();
    v.extend_from_slice(b);
    w.write_all(&v).await?;
    w.flush().await
}

async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut lb = [0u8; 2];
    r.read_exact(&mut lb).await?;
    let mut b = vec![0u8; u16::from_be_bytes(lb) as usize];
    r.read_exact(&mut b).await?;
    Ok(b)
}

/// Runs the handshake as the app (initiator). Fails if the agent does not know the same key.
pub async fn connect(addr: (&str, u16), key: &Key, timeout: Duration) -> io::Result<(Sender, Receiver)> {
    let stream = tokio::time::timeout(timeout, TcpStream::connect(addr)).await.map_err(|_| err("connection timed out"))??;
    let _ = stream.set_nodelay(true);
    connect_stream(stream, key, timeout).await
}

/// Same, over any byte stream.
pub async fn connect_stream<S>(stream: S, key: &Key, timeout: Duration) -> io::Result<(Sender, Receiver)>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut r, mut w) = tokio::io::split(stream);
    let params = PATTERN.parse().map_err(err)?;
    let mut hs = Builder::new(params).psk(0, key).build_initiator().map_err(err)?;
    let step = async {
        let mut buf = vec![0u8; 512];
        let n = hs.write_message(&[], &mut buf).map_err(err)?;
        write_frame(&mut w, &buf[..n]).await?;
        let reply = read_frame(&mut r).await?;
        let mut out = vec![0u8; 512];
        hs.read_message(&reply, &mut out).map_err(|_| err("This machine did not accept the pairing key"))?;
        Ok::<_, io::Error>(())
    };
    tokio::time::timeout(timeout, step).await.map_err(|_| err("handshake timed out"))??;
    let st = Arc::new(hs.into_stateless_transport_mode().map_err(err)?);
    Ok((Sender { w: Box::new(w), st: st.clone(), nonce: 0 }, Receiver { r: Box::new(r), st, nonce: 0 }))
}

/// Runs the handshake as the agent (responder). A client with the wrong key never gets past it.
pub async fn accept(stream: TcpStream, key: &Key, timeout: Duration) -> io::Result<(Sender, Receiver)> {
    let _ = stream.set_nodelay(true);
    accept_stream(stream, key, timeout).await
}

pub async fn accept_stream<S>(stream: S, key: &Key, timeout: Duration) -> io::Result<(Sender, Receiver)>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut r, mut w) = tokio::io::split(stream);
    let params = PATTERN.parse().map_err(err)?;
    let mut hs = Builder::new(params).psk(0, key).build_responder().map_err(err)?;
    let step = async {
        let first = read_frame(&mut r).await?;
        let mut out = vec![0u8; 512];
        hs.read_message(&first, &mut out).map_err(|_| err("bad key"))?;
        let mut buf = vec![0u8; 512];
        let n = hs.write_message(&[], &mut buf).map_err(err)?;
        write_frame(&mut w, &buf[..n]).await?;
        Ok::<_, io::Error>(())
    };
    tokio::time::timeout(timeout, step).await.map_err(|_| err("handshake timed out"))??;
    let st = Arc::new(hs.into_stateless_transport_mode().map_err(err)?);
    Ok((Sender { w: Box::new(w), st: st.clone(), nonce: 0 }, Receiver { r: Box::new(r), st, nonce: 0 }))
}

/// Tells the computer app which paired phone is connecting (so it can pick that phone's key). Not secret.
pub fn phone_id(key: &Key) -> String {
    use blake2::{Blake2s256, Digest};
    let mut h = Blake2s256::new();
    h.update(b"fleet-phone-id-v1");
    h.update(key);
    h.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- one question, one answer
//
// The phone app talks to the computer app over plain HTTP on the home network. Nothing readable travels in those
// requests: each one is a fresh Noise handshake keyed with the secret the two already share, the question rides in
// the first handshake message and the answer comes back under the session key.

/// A question that was sent and waits for its answer.
pub struct Asked(snow::HandshakeState);

/// Starts an exchange: returns the bytes to send. `question` must be small (under 60 000 bytes).
pub fn ask(key: &Key, question: &[u8]) -> io::Result<(Asked, Vec<u8>)> {
    if question.len() > SEGMENT {
        return Err(err("question too large"));
    }
    let mut hs = Builder::new(PATTERN.parse().map_err(err)?).psk(0, key).build_initiator().map_err(err)?;
    let mut buf = vec![0u8; question.len() + 128];
    let n = hs.write_message(question, &mut buf).map_err(err)?;
    buf.truncate(n);
    Ok((Asked(hs), buf))
}

impl Asked {
    /// Decrypts the answer. Fails if the other side does not hold the same key.
    pub fn answer(mut self, reply: &[u8]) -> io::Result<Vec<u8>> {
        let (first, mut rest) = take(reply)?;
        let mut scratch = vec![0u8; first.len() + 16];
        self.0.read_message(first, &mut scratch).map_err(|_| err("wrong key"))?;
        let st = self.0.into_stateless_transport_mode().map_err(err)?;
        let mut out = Vec::new();
        let mut nonce = 0u64;
        loop {
            let (ct, more) = take(rest)?;
            rest = more;
            let mut pt = vec![0u8; ct.len()];
            let n = st.read_message(nonce, ct, &mut pt).map_err(|_| err("decryption failed"))?;
            nonce += 1;
            if n == 0 {
                return Err(err("empty segment"));
            }
            out.extend_from_slice(&pt[1..n]);
            if out.len() > MAX_MESSAGE {
                return Err(err("answer too large"));
            }
            if pt[0] == 0 {
                return Ok(out);
            }
        }
    }
}

/// A question that was received and can be answered once.
pub struct Answering(snow::HandshakeState);

/// Reads a question. Fails if it was not made with `key`.
pub fn answer(key: &Key, request: &[u8]) -> io::Result<(Vec<u8>, Answering)> {
    let mut hs = Builder::new(PATTERN.parse().map_err(err)?).psk(0, key).build_responder().map_err(err)?;
    let mut q = vec![0u8; request.len() + 16];
    let n = hs.read_message(request, &mut q).map_err(|_| err("wrong key"))?;
    q.truncate(n);
    Ok((q, Answering(hs)))
}

impl Answering {
    pub fn seal(mut self, reply: &[u8]) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; 128];
        let n = self.0.write_message(&[], &mut buf).map_err(err)?;
        let mut wire = (n as u16).to_be_bytes().to_vec();
        wire.extend_from_slice(&buf[..n]);
        let st = self.0.into_stateless_transport_mode().map_err(err)?;
        let mut chunks: Vec<&[u8]> = reply.chunks(SEGMENT).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len() - 1;
        for (i, c) in chunks.into_iter().enumerate() {
            let mut seg = Vec::with_capacity(c.len() + 1);
            seg.push(if i == last { 0 } else { 1 });
            seg.extend_from_slice(c);
            let mut out = vec![0u8; seg.len() + 16];
            let len = st.write_message(i as u64, &seg, &mut out).map_err(err)?;
            wire.extend_from_slice(&(len as u16).to_be_bytes());
            wire.extend_from_slice(&out[..len]);
        }
        Ok(wire)
    }
}

fn take(b: &[u8]) -> io::Result<(&[u8], &[u8])> {
    if b.len() < 2 {
        return Err(err("short answer"));
    }
    let n = u16::from_be_bytes([b[0], b[1]]) as usize;
    if b.len() < 2 + n {
        return Err(err("short answer"));
    }
    Ok((&b[2..2 + n], &b[2 + n..]))
}

/// The key for the one exchange that pairs a phone: made from the code on the computer's screen, so the code itself
/// is never sent and a wrong code simply fails to decrypt.
pub fn code_key(code: &str) -> Key {
    use blake2::{Blake2s256, Digest};
    let mut h = Blake2s256::new();
    h.update(b"fleet-pair-code-v1");
    h.update(code.trim().as_bytes());
    h.finalize().into()
}

/// Keys travel in links as URL-safe base64 without padding.
pub fn key_to_string(k: &Key) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in k.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            s.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    s
}

pub fn key_from_string(s: &str) -> Option<Key> {
    let mut bits = 0u32;
    let mut nb = 0;
    let mut out = Vec::new();
    for ch in s.trim().bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => continue,
            _ => return None,
        } as u32;
        bits = bits << 6 | v;
        nb += 6;
        if nb >= 8 {
            nb -= 8;
            out.push((bits >> nb) as u8);
            bits &= (1 << nb) - 1;
        }
    }
    out.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_and_answer() {
        let key: Key = [9u8; 32];
        let (asked, wire) = ask(&key, b"hello").unwrap();
        assert!(!wire.windows(5).any(|w| w == b"hello"), "the question is not readable on the wire");
        let (q, answering) = answer(&key, &wire).unwrap();
        assert_eq!(q, b"hello");
        let big = vec![7u8; 150_000];
        let reply = answering.seal(&big).unwrap();
        assert_eq!(asked.answer(&reply).unwrap(), big);
    }

    #[test]
    fn wrong_key_is_refused() {
        let (asked, wire) = ask(&code_key("123456"), b"{}").unwrap();
        assert!(answer(&code_key("123457"), &wire).is_err());
        let (_, a) = answer(&code_key("123456"), &wire).unwrap();
        let mut reply = a.seal(b"ok").unwrap();
        let n = reply.len();
        reply[n - 1] ^= 1;
        assert!(asked.answer(&reply).is_err(), "a changed answer is refused");
    }

    #[test]
    fn keys_round_trip() {
        let key: Key = core::array::from_fn(|i| i as u8 * 7);
        assert_eq!(key_from_string(&key_to_string(&key)), Some(key));
        assert_eq!(key_from_string("not a key"), None);
    }
}
