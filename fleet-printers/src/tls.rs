//! Encrypted connections to printers that speak TLS on the home network with a certificate of their
//! maker's own (Bambu Lab). Such a certificate cannot be checked the way a web site's is: nothing public
//! vouches for it, and it is of a kind the usual checkers do not even read. What can be checked, is:
//!
//!   - the printer proves that it holds the key its certificate names (the handshake's signature);
//!   - the certificate names the printer that is expected (its serial number), when that is known;
//!   - it is the same certificate this printer showed the first time (it is remembered from then on).
//!
//! A certificate whose key is of a kind that cannot be checked here is let through and not remembered,
//! so that an unusual printer still works; one that has been remembered is never let through unchecked.
use crate::dir;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned,
};
use serde_json::{json, Value};
use std::{
    net::{TcpStream, ToSocketAddrs},
    sync::{Arc, Mutex},
    time::Duration,
};

pub type Stream = StreamOwned<ClientConnection, TcpStream>;

/// One piece of DER: its tag, its contents, and what follows it.
fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = b.split_first()?;
    let (&l0, rest) = rest.split_first()?;
    let (len, rest) = if l0 < 0x80 {
        (l0 as usize, rest)
    } else {
        let n = (l0 & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (rest[..n].iter().fold(0usize, |a, &x| (a << 8) | x as usize), &rest[n..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

fn seq(b: &[u8]) -> Option<(&[u8], &[u8])> {
    match tlv(b)? {
        (0x30, inner, rest) => Some((inner, rest)),
        _ => None,
    }
}

/// The texts in a name (who a certificate is for, or who issued it); the common name first.
fn name_texts(mut name: &[u8]) -> Vec<String> {
    let (mut cn, mut others) = (Vec::new(), Vec::new());
    while let Some((0x31, set, rest)) = tlv(name) {
        name = rest;
        let Some((atv, _)) = seq(set) else { continue };
        let Some((0x06, oid, value)) = tlv(atv) else { continue };
        let Some((_, text, _)) = tlv(value) else { continue };
        let text = String::from_utf8_lossy(text).trim().to_string();
        if oid == [0x55, 0x04, 0x03] {
            cn.push(text);
        } else {
            others.push(text);
        }
    }
    cn.extend(others);
    cn
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum KeyKind {
    Rsa,
    Ec,
    Ed25519,
}

#[derive(Default)]
struct Cert {
    /// who it is for: a printer's serial number
    cn: String,
    issuer: String,
    key: Option<(KeyKind, Vec<u8>)>,
}

/// Reads the few things needed out of a certificate, of the first kind (which has no version field)
/// as well as today's.
fn read_cert(der: &[u8]) -> Option<Cert> {
    let (cert, _) = seq(der)?;
    let (mut tbs, _) = seq(cert)?;
    if tbs.first() == Some(&0xA0) {
        tbs = tlv(tbs)?.2;
    }
    let (_, _, r) = tlv(tbs)?; // its number
    let (_, r) = seq(r)?; // how it was signed
    let (issuer, r) = seq(r)?;
    let (_, r) = seq(r)?; // when it is valid
    let (subject, r) = seq(r)?;
    let (spki, _) = seq(r)?;
    let mut out = Cert { cn: name_texts(subject).into_iter().next().unwrap_or_default(), issuer: name_texts(issuer).join(" "), key: None };
    let key = || -> Option<(KeyKind, Vec<u8>)> {
        let (alg, r) = seq(spki)?;
        let (0x06, oid, _) = tlv(alg)? else { return None };
        let (0x03, bits, _) = tlv(r)? else { return None };
        let key = bits.get(1..)?.to_vec();
        const RSA: [u8; 9] = [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
        const EC: [u8; 7] = [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
        const ED: [u8; 3] = [0x2B, 0x65, 0x70];
        if oid == RSA {
            // keys shorter than 2048 bits cannot be checked here
            let (inner, _) = seq(&key)?;
            let (0x02, n, _) = tlv(inner)? else { return None };
            let n = n.iter().skip_while(|&&b| b == 0).count();
            (n >= 255).then_some((KeyKind::Rsa, key))
        } else if oid == EC {
            Some((KeyKind::Ec, key))
        } else if oid == ED {
            Some((KeyKind::Ed25519, key))
        } else {
            None
        }
    };
    out.key = key();
    Some(out)
}

fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn signed_by(kind: KeyKind, key: &[u8], scheme: SignatureScheme, message: &[u8], sig: &[u8]) -> bool {
    use ring::signature as s;
    let algs: &[&dyn s::VerificationAlgorithm] = match (kind, scheme) {
        (KeyKind::Rsa, SignatureScheme::RSA_PKCS1_SHA256) => &[&s::RSA_PKCS1_2048_8192_SHA256],
        (KeyKind::Rsa, SignatureScheme::RSA_PKCS1_SHA384) => &[&s::RSA_PKCS1_2048_8192_SHA384],
        (KeyKind::Rsa, SignatureScheme::RSA_PKCS1_SHA512) => &[&s::RSA_PKCS1_2048_8192_SHA512],
        (KeyKind::Rsa, SignatureScheme::RSA_PSS_SHA256) => &[&s::RSA_PSS_2048_8192_SHA256],
        (KeyKind::Rsa, SignatureScheme::RSA_PSS_SHA384) => &[&s::RSA_PSS_2048_8192_SHA384],
        (KeyKind::Rsa, SignatureScheme::RSA_PSS_SHA512) => &[&s::RSA_PSS_2048_8192_SHA512],
        // (before TLS 1.3 the curve and the hash are not tied to each other)
        (KeyKind::Ec, SignatureScheme::ECDSA_NISTP256_SHA256) => &[&s::ECDSA_P256_SHA256_ASN1, &s::ECDSA_P384_SHA256_ASN1],
        (KeyKind::Ec, SignatureScheme::ECDSA_NISTP384_SHA384) => &[&s::ECDSA_P384_SHA384_ASN1, &s::ECDSA_P256_SHA384_ASN1],
        (KeyKind::Ed25519, SignatureScheme::ED25519) => &[&s::ED25519],
        _ => &[],
    };
    algs.iter().any(|a| s::UnparsedPublicKey::new(*a, key).verify(message, sig).is_ok())
}

// ---------------------------------------------------------------- remembered certificates

static TRUST: Mutex<()> = Mutex::new(());

fn trust_file() -> std::path::PathBuf {
    dir().join("trust.json")
}

fn trust_read() -> Value {
    std::fs::read(trust_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(|v: &Value| v.is_object()).unwrap_or_else(|| json!({}))
}

fn remembered(who: &str) -> Option<String> {
    let _g = TRUST.lock().unwrap();
    trust_read()[who].as_str().map(String::from)
}

fn remember(who: &str, fp: &str) {
    let _g = TRUST.lock().unwrap();
    let mut all = trust_read();
    if all[who] == fp {
        return;
    }
    all[who] = json!(fp);
    let tmp = trust_file().with_extension("tmp");
    if std::fs::write(&tmp, all.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, trust_file());
    }
}

/// Forgets the certificate remembered for a printer: when it is added (again), what it shows then counts.
pub fn forget(who: &str) {
    if who.is_empty() {
        return;
    }
    let _g = TRUST.lock().unwrap();
    let mut all = trust_read();
    if all.as_object_mut().map_or(false, |m| m.remove(who).is_some()) {
        let _ = std::fs::write(trust_file(), all.to_string());
    }
}

// ---------------------------------------------------------------- the check

/// What the printer showed.
#[derive(Clone, Default, Debug)]
pub struct Seen {
    pub cn: String,
    pub issuer: String,
    pub fp: String,
    /// its key was of a kind that could be checked, and it was
    pub checked: bool,
}

/// (Messages meant for the person start with this, to tell them from the TLS library's own.)
const OURS: &str = "FLEET:";

#[derive(Debug)]
struct Check {
    expect: String,
    seen: Mutex<Option<Seen>>,
}

impl Check {
    fn signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        match read_cert(cert.as_ref()).and_then(|c| c.key) {
            None => Ok(HandshakeSignatureValid::assertion()),
            Some((kind, key)) if signed_by(kind, &key, dss.scheme, message, dss.signature()) => Ok(HandshakeSignatureValid::assertion()),
            Some(_) => Err(rustls::Error::General(format!("{OURS}What answers at that address could not prove that it is the printer. Fleet did not send it anything."))),
        }
    }
}

impl ServerCertVerifier for Check {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, _between: &[CertificateDer<'_>], _name: &ServerName<'_>, _ocsp: &[u8], _now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end.as_ref());
        let cert = read_cert(end.as_ref()).unwrap_or_default();
        if !self.expect.is_empty() && !cert.cn.is_empty() && cert.cn != self.expect {
            return Err(rustls::Error::General(format!("{OURS}Another printer answers at that address now (number {}). Check the printer's address in its settings in Fleet.", cert.cn)));
        }
        let who = if cert.cn.is_empty() { self.expect.clone() } else { cert.cn.clone() };
        if let Some(old) = remembered(&who).filter(|_| !who.is_empty()) {
            if old != fp {
                return Err(rustls::Error::General(format!("{OURS}This printer shows a different certificate than when it was added. If it was reset or repaired, remove it from Fleet and add it again; if not, something else on the network may be answering in its place.")));
            }
        }
        *self.seen.lock().unwrap() = Some(Seen { cn: cert.cn, issuer: cert.issuer, fp, checked: cert.key.is_some() });
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ED25519,
        ]
    }
}

/// Why a connection could not be made.
pub struct Fail {
    /// nothing answered at all (the printer is off, or on another network)
    pub away: bool,
    pub msg: String,
}

/// The way to one printer. Connections made from the same `Tls` continue each other's session, which
/// the printers' file transfer wants.
#[derive(Clone)]
pub struct Tls {
    cfg: Arc<ClientConfig>,
    check: Arc<Check>,
    name: ServerName<'static>,
    host: String,
    keep: bool,
}

impl Tls {
    /// `expect`: the printer's serial number, when known. `keep`: remember its certificate.
    pub fn new(host: &str, expect: &str, keep: bool) -> Result<Tls, String> {
        let check = Arc::new(Check { expect: expect.to_string(), seen: Mutex::new(None) });
        // (the library would rather have a newer provider for the sake of key exchanges these printers do not offer)
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        // TLS 1.2 only: some of these printers never answer a TLS 1.3 greeting
        let cfg = ClientConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS12]).map_err(|e| e.to_string())?.dangerous().with_custom_certificate_verifier(check.clone()).with_no_client_auth();
        let name = ServerName::try_from(host.trim_matches(['[', ']']).to_string()).map_err(|_| "That is not a valid printer address".to_string())?;
        Ok(Tls { cfg: Arc::new(cfg), check, name, host: host.to_string(), keep })
    }

    pub fn seen(&self) -> Option<Seen> {
        self.check.seen.lock().unwrap().clone()
    }

    /// Connects and greets; the stream is ready for use, with `secs` as its patience for each read and write.
    pub fn open(&self, port: u16, secs: u64) -> Result<Stream, Fail> {
        let tcp = self.tcp(port, secs)?;
        self.greet(tcp)
    }

    /// Only the connection, not yet encrypted (file transfers greet later, once the printer says go).
    pub fn tcp(&self, port: u16, secs: u64) -> Result<TcpStream, Fail> {
        let away = || Fail { away: true, msg: format!("Cannot reach the printer at {}. Check that it is on and on the same network.", self.host) };
        let addrs: Vec<_> = (self.host.as_str(), port).to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
        let tcp = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(4)).ok()).ok_or_else(away)?;
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(secs.max(1))));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(secs.max(1))));
        Ok(tcp)
    }

    pub fn greet(&self, mut tcp: TcpStream) -> Result<Stream, Fail> {
        let mut conn = ClientConnection::new(self.cfg.clone(), self.name.clone()).map_err(|e| Fail { away: false, msg: e.to_string() })?;
        while conn.is_handshaking() {
            if let Err(e) = conn.complete_io(&mut tcp) {
                let text = e.to_string();
                let msg = match text.find(OURS) {
                    Some(i) => text[i + OURS.len()..].to_string(),
                    None => "Something answers at that address, but not the way this kind of printer does. Check the address, and that the printer's software is up to date.".to_string(),
                };
                return Err(Fail { away: false, msg });
            }
        }
        if self.keep {
            if let Some(s) = self.seen().filter(|s| s.checked && !s.cn.is_empty()) {
                remember(&s.cn, &s.fp);
            }
        }
        Ok(StreamOwned::new(conn, tcp))
    }
}

/// Ends a stream the polite way, so that the other side knows nothing was cut off (file transfers need it).
pub fn finish(mut s: Stream) {
    use std::io::{Read, Write};
    s.conn.send_close_notify();
    let _ = s.flush();
    let _ = s.conn.complete_io(&mut s.sock);
    let _ = s.sock.shutdown(std::net::Shutdown::Write);
    let _ = s.sock.set_read_timeout(Some(Duration::from_secs(3)));
    let mut sink = [0u8; 512];
    while matches!(s.sock.read(&mut sink), Ok(n) if n > 0) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lengths_long_and_short() {
        assert_eq!(tlv(&[0x02, 0x01, 0x05, 0xFF]), Some((0x02, &[0x05][..], &[0xFF][..])));
        let mut long = vec![0x04, 0x82, 0x01, 0x00];
        long.extend(vec![7u8; 256]);
        assert_eq!(tlv(&long).map(|(t, c, r)| (t, c.len(), r.len())), Some((0x04, 256, 0)));
        assert_eq!(tlv(&[0x04, 0x05, 1, 2]), None, "shorter than it says");
        assert_eq!(tlv(&[0x04, 0x80]), None);
    }

    #[test]
    fn names_in_a_certificate() {
        // SET { SEQ { OID 2.5.4.10, "BBL" } }, SET { SEQ { OID 2.5.4.3, "01P00A123456789" } }
        let name = [&[0x31, 0x0C, 0x30, 0x0A, 0x06, 0x03, 0x55, 0x04, 0x0A, 0x0C, 0x03][..], b"BBL", &[0x31, 0x18, 0x30, 0x16, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0F][..], b"01P00A123456789"].concat();
        assert_eq!(name_texts(&name), vec!["01P00A123456789".to_string(), "BBL".to_string()]);
        assert!(read_cert(&[0x30, 0x03, 0x02, 0x01, 0x00]).is_none());
    }
}
