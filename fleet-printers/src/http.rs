//! Small HTTP helpers on top of ureq: JSON requests, uploads with a known length (printer firmware does
//! not take chunked bodies), multipart forms and HTTP Digest sign-in (PrusaLink).
use serde_json::Value;
use std::{
    io::{Cursor, Read},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};

/// What went wrong with a request. `status` 0: the printer could not be reached at all.
#[derive(Debug)]
pub struct Fail {
    pub status: u16,
    pub text: String,
    pub auth: String,
}

impl Fail {
    /// The sentence shown to the person.
    pub fn say(&self, host: &str) -> String {
        match self.status {
            0 => format!("Cannot reach the printer at {host}. Check that it is on and on the same network."),
            401 | 403 => "The printer did not accept the key. Check it in the printer's settings.".into(),
            409 => "The printer is busy or not ready for that right now.".into(),
            404 => "The printer does not know that file or request.".into(),
            s => {
                let t: String = self.text.chars().take(160).collect();
                if t.trim().is_empty() {
                    format!("The printer answered with an error ({s}).")
                } else {
                    format!("The printer answered with an error ({s}): {}", t.trim())
                }
            }
        }
    }
}

struct Digest {
    realm: String,
    nonce: String,
    opaque: String,
    qop: bool,
    nc: u32,
}

pub struct Http {
    pub base: String,
    headers: Vec<(String, String)>,
    agent: ureq::Agent,
    login: Option<(String, String)>,
    digest: Mutex<Option<Digest>>,
}

fn hex_md5(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

/// The value of one `name="value"` (or name=value) pair in a WWW-Authenticate header.
fn auth_param(h: &str, name: &str) -> String {
    for part in h.split(',') {
        let part = part.trim().trim_start_matches("Digest").trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case(name) {
                return v.trim().trim_matches('"').to_string();
            }
        }
    }
    String::new()
}

/// Percent-encodes a path (keeps `/`) or, with `query`, one query value.
pub fn enc(s: &str, query: bool) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') || (b == b'/' && !query);
        if keep {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

impl Http {
    /// `secs`: how long to wait for an answer (reading), not for the whole request.
    pub fn new(base: String, secs: u64) -> Http {
        let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(4)).timeout_read(Duration::from_secs(secs)).timeout_write(Duration::from_secs(30)).redirects(3).build();
        Http { base, headers: Vec::new(), agent, login: None, digest: Mutex::new(None) }
    }

    pub fn with(mut self, name: &str, value: &str) -> Http {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Name and password for printers that ask with HTTP Digest.
    pub fn login(mut self, user: &str, pass: &str) -> Http {
        self.login = Some((user.into(), pass.into()));
        self
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}{}", self.base, path)
        }
    }

    fn authorization(&self, method: &str, path: &str) -> Option<String> {
        let (user, pass) = self.login.as_ref()?;
        let mut g = self.digest.lock().unwrap();
        let d = g.as_mut()?;
        d.nc += 1;
        let uri = if path.starts_with("http") { path.splitn(4, '/').nth(3).map(|p| format!("/{p}")).unwrap_or_else(|| "/".into()) } else { path.to_string() };
        let ha1 = hex_md5(&format!("{user}:{}:{pass}", d.realm));
        let ha2 = hex_md5(&format!("{method}:{uri}"));
        let mut h = format!("Digest username=\"{user}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\"", d.realm, d.nonce);
        if d.qop {
            let (nc, cnonce) = (format!("{:08x}", d.nc), crate::rand_hex(8));
            let resp = hex_md5(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", d.nonce));
            h.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\", response=\"{resp}\""));
        } else {
            h.push_str(&format!(", response=\"{}\"", hex_md5(&format!("{ha1}:{}:{ha2}", d.nonce))));
        }
        if !d.opaque.is_empty() {
            h.push_str(&format!(", opaque=\"{}\"", d.opaque));
        }
        Some(h)
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        let mut r = self.agent.request(method, &self.url(path));
        for (k, v) in &self.headers {
            r = r.set(k, v);
        }
        if let Some(a) = self.authorization(method, path) {
            r = r.set("Authorization", &a);
        }
        r
    }

    /// Remembers a Digest question from a refused answer. True if there is now one to answer.
    fn learn(&self, f: &Fail) -> bool {
        if f.status != 401 || self.login.is_none() || !f.auth.to_ascii_lowercase().contains("digest") {
            return false;
        }
        let nonce = auth_param(&f.auth, "nonce");
        if nonce.is_empty() {
            return false;
        }
        *self.digest.lock().unwrap() = Some(Digest { realm: auth_param(&f.auth, "realm"), nonce, opaque: auth_param(&f.auth, "opaque"), qop: auth_param(&f.auth, "qop").contains("auth"), nc: 0 });
        true
    }

    fn done(r: Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, Fail> {
        match r {
            Ok(resp) => Ok(resp),
            Err(ureq::Error::Status(code, resp)) => {
                let auth = resp.header("WWW-Authenticate").unwrap_or("").to_string();
                let mut text = String::new();
                let _ = resp.into_reader().take(4096).read_to_string(&mut text);
                Err(Fail { status: code, text, auth })
            }
            Err(e) => Err(Fail { status: 0, text: e.to_string(), auth: String::new() }),
        }
    }

    /// A request with an optional small body; answers a Digest question once if the printer asks.
    pub fn raw(&self, method: &str, path: &str, body: Option<(&str, &[u8])>, extra: &[(&str, &str)]) -> Result<ureq::Response, Fail> {
        let go = || {
            let mut r = self.request(method, path);
            for (k, v) in extra {
                r = r.set(k, v);
            }
            Self::done(match body {
                Some((ctype, bytes)) => r.set("Content-Type", ctype).send_bytes(bytes),
                None => r.call(),
            })
        };
        match go() {
            Err(f) if self.learn(&f) => go(),
            r => r,
        }
    }

    /// GET or a JSON request; the answer parsed as JSON (null when the answer has no body).
    pub fn json(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Fail> {
        let bytes = body.map(|b| b.to_string().into_bytes());
        let resp = self.raw(method, path, bytes.as_deref().map(|b| ("application/json", b)), &[("Accept", "application/json")])?;
        let mut text = String::new();
        resp.into_reader().take(64 << 20).read_to_string(&mut text).map_err(|e| Fail { status: 0, text: e.to_string(), auth: String::new() })?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|_| Fail { status: 500, text: "the answer was not JSON".into(), auth: String::new() })
    }

    /// Asks once without a body so that a Digest question (if the printer uses one) is answered
    /// before a large upload starts, not after it.
    pub fn prime(&self, path: &str) {
        if self.login.is_some() && self.digest.lock().unwrap().is_none() {
            let _ = self.raw("GET", path, None, &[]);
        }
    }

    /// Sends a body of known length from a reader, for a printer whose answer is not read: it only
    /// says that it has the file, and may keep the connection open after that.
    pub fn send_quiet(&self, method: &str, path: &str, ctype: &str, len: u64, body: impl Read) -> Result<(), Fail> {
        Self::done(self.request(method, path).set("Content-Type", ctype).set("Content-Length", &len.to_string()).send(body)).map(|_| ())
    }

    /// Sends a body of known length from a reader. The answer as JSON if it is JSON.
    pub fn send(&self, method: &str, path: &str, ctype: &str, len: u64, body: impl Read, extra: &[(&str, &str)]) -> Result<Value, Fail> {
        let mut r = self.request(method, path).set("Content-Type", ctype).set("Content-Length", &len.to_string());
        for (k, v) in extra {
            r = r.set(k, v);
        }
        let resp = Self::done(r.send(body))?;
        let mut text = String::new();
        let _ = resp.into_reader().take(1 << 20).read_to_string(&mut text);
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

/// Counts what has been read, so an upload can show how far it is.
pub struct Counting<'a, T: Read> {
    pub inner: T,
    pub sent: &'a AtomicU64,
}

impl<T: Read> Read for Counting<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// A multipart/form-data body: the text fields, then one file. Returns the content type, the whole
/// length and the reader.
pub fn multipart<'a>(fields: &[(&str, &str)], file_field: &str, filename: &str, file: impl Read + 'a, file_len: u64) -> (String, u64, impl Read + 'a) {
    let b = format!("----fleet{}", crate::rand_hex(12));
    let mut head = String::new();
    for (k, v) in fields {
        head.push_str(&format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"));
    }
    let safe: String = filename.chars().map(|c| if c == '"' || c == '\r' || c == '\n' || c == '\\' { '_' } else { c }).collect();
    head.push_str(&format!("--{b}\r\nContent-Disposition: form-data; name=\"{file_field}\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n"));
    let tail = format!("\r\n--{b}--\r\n");
    let len = head.len() as u64 + file_len + tail.len() as u64;
    (format!("multipart/form-data; boundary={b}"), len, Cursor::new(head.into_bytes()).chain(file).chain(Cursor::new(tail.into_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_paths_and_values() {
        assert_eq!(enc("my file (1).gcode", false), "my%20file%20%281%29.gcode");
        assert_eq!(enc("a/b c.gcode", false), "a/b%20c.gcode");
        assert_eq!(enc("a/b&c", true), "a%2Fb%26c");
    }

    #[test]
    fn reads_a_digest_question() {
        let h = "Digest realm=\"Printer API\", nonce=\"abc123\", qop=\"auth\", opaque=\"xyz\"";
        assert_eq!(auth_param(h, "realm"), "Printer API");
        assert_eq!(auth_param(h, "nonce"), "abc123");
        assert_eq!(auth_param(h, "qop"), "auth");
        assert_eq!(auth_param(h, "opaque"), "xyz");
    }

    #[test]
    fn digest_answer_matches_the_rfc_example() {
        // RFC 2617 section 3.5, with the client nonce fixed by hand
        let ha1 = hex_md5("Mufasa:testrealm@host.com:Circle Of Life");
        let ha2 = hex_md5("GET:/dir/index.html");
        let resp = hex_md5(&format!("{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:00000001:0a4f113b:auth:{ha2}"));
        assert_eq!(resp, "6629fae49393a05397450978507c4ef1");
    }

    #[test]
    fn multipart_length_is_exact() {
        let (ct, len, mut r) = multipart(&[("root", "gcodes"), ("print", "true")], "file", "a \"b\".gcode", Cursor::new(b"G1 X1\n".to_vec()), 6);
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all.len() as u64, len);
        assert!(ct.starts_with("multipart/form-data; boundary=----fleet"));
        let s = String::from_utf8(all).unwrap();
        assert!(s.contains("name=\"root\"\r\n\r\ngcodes\r\n"));
        assert!(s.contains("filename=\"a _b_.gcode\""));
        assert!(s.contains("\r\n\r\nG1 X1\n\r\n--"));
    }
}
