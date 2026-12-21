//! Just enough MQTT (version 3.1.1) to talk to a printer that is its own broker: sign in, listen to
//! one topic, send requests, stay alive. Works over anything that reads and writes.
use std::io::{self, ErrorKind, Read, Write};

#[derive(Debug, PartialEq)]
pub enum Packet {
    /// the answer to signing in: 0 is yes, 4 and 5 mean the name or password was not accepted
    ConnAck(u8),
    Publish { topic: String, payload: Vec<u8> },
    /// the answer to asking for a topic; 0x80 means no
    SubAck(u8),
    Other,
}

pub struct Mqtt<S: Read + Write> {
    pub s: S,
    buf: Vec<u8>,
    next: u16,
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let b = (n % 128) as u8;
        n /= 128;
        out.push(if n > 0 { b | 0x80 } else { b });
        if n == 0 {
            break;
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    // (a text longer than this cannot be said at all: cut it rather than lie about its length)
    let b = &s.as_bytes()[..s.len().min(65535)];
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    put_len(&mut out, body.len());
    out.extend_from_slice(body);
    out
}

/// One whole packet from the front of `buf`, if there is one: its first byte, its body, its length in all.
fn whole(buf: &[u8]) -> io::Result<Option<(u8, &[u8], usize)>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (mut len, mut shift, mut i) = (0usize, 0, 1);
    loop {
        let Some(&b) = buf.get(i) else { return Ok(None) };
        len |= ((b & 0x7f) as usize) << shift;
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 21 {
            return Err(io::Error::new(ErrorKind::InvalidData, "not MQTT"));
        }
    }
    if len > 16 << 20 {
        return Err(io::Error::new(ErrorKind::InvalidData, "too large"));
    }
    Ok((buf.len() >= i + len).then(|| (buf[0], &buf[i..i + len], i + len)))
}

impl<S: Read + Write> Mqtt<S> {
    pub fn new(s: S) -> Mqtt<S> {
        Mqtt { s, buf: Vec::new(), next: 1 }
    }

    fn send(&mut self, p: Vec<u8>) -> io::Result<()> {
        self.s.write_all(&p)?;
        self.s.flush()
    }

    pub fn connect(&mut self, client: &str, user: &str, pass: &str, keep_alive: u16) -> io::Result<()> {
        let mut b = Vec::new();
        put_str(&mut b, "MQTT");
        b.push(4); // version 3.1.1
        b.push(0xC2); // a name, a password, a fresh session
        b.extend_from_slice(&keep_alive.to_be_bytes());
        put_str(&mut b, client);
        put_str(&mut b, user);
        put_str(&mut b, pass);
        self.send(packet(0x10, &b))
    }

    pub fn subscribe(&mut self, topic: &str) -> io::Result<()> {
        let mut b = self.id().to_be_bytes().to_vec();
        put_str(&mut b, topic);
        b.push(0);
        self.send(packet(0x82, &b))
    }

    fn id(&mut self) -> u16 {
        let id = self.next;
        self.next = if self.next == u16::MAX { 1 } else { self.next + 1 };
        id
    }

    /// `sure`: ask the printer to confirm that it got the message (it is sent with more priority, too).
    pub fn publish(&mut self, topic: &str, payload: &[u8], sure: bool) -> io::Result<()> {
        let mut b = Vec::new();
        put_str(&mut b, topic);
        if sure {
            b.extend_from_slice(&self.id().to_be_bytes());
        }
        b.extend_from_slice(payload);
        self.send(packet(if sure { 0x32 } else { 0x30 }, &b))
    }

    pub fn ping(&mut self) -> io::Result<()> {
        self.send(vec![0xC0, 0])
    }

    pub fn bye(&mut self) {
        let _ = self.send(vec![0xE0, 0]);
    }

    /// The next packet, or `None` when nothing whole has arrived within the stream's patience.
    pub fn read(&mut self) -> io::Result<Option<Packet>> {
        loop {
            if let Some((first, body, used)) = whole(&self.buf)? {
                let p = match first >> 4 {
                    2 => Packet::ConnAck(body.get(1).copied().unwrap_or(255)),
                    3 => {
                        let n = body.get(..2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize).unwrap_or(0);
                        let topic = String::from_utf8_lossy(body.get(2..2 + n).unwrap_or(&[])).to_string();
                        let qos = (first >> 1) & 3;
                        let at = 2 + n + if qos > 0 { 2 } else { 0 };
                        let ack = (qos == 1).then(|| body.get(2 + n..4 + n).map(|b| [b[0], b[1]])).flatten();
                        let payload = body.get(at..).unwrap_or(&[]).to_vec();
                        self.buf.drain(..used);
                        if let Some(id) = ack {
                            self.send(vec![0x40, 2, id[0], id[1]])?;
                        }
                        return Ok(Some(Packet::Publish { topic, payload }));
                    }
                    9 => Packet::SubAck(body.get(2).copied().unwrap_or(0x80)),
                    _ => Packet::Other,
                };
                self.buf.drain(..used);
                return Ok(Some(p));
            }
            let mut chunk = [0u8; 16384];
            match self.s.read(&mut chunk) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Pipe {
        from: Cursor<Vec<u8>>,
        to: Vec<u8>,
    }
    impl Read for Pipe {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            match self.from.read(b)? {
                0 => Err(ErrorKind::WouldBlock.into()),
                n => Ok(n),
            }
        }
    }
    impl Write for Pipe {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.to.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn says_hello_the_standard_way() {
        let mut m = Mqtt::new(Pipe { from: Cursor::new(vec![]), to: vec![] });
        m.connect("c", "bblp", "12345678", 60).unwrap();
        assert_eq!(m.s.to, [&[0x10, 29, 0, 4][..], b"MQTT", &[4, 0xC2, 0, 60, 0, 1], b"c", &[0, 4], b"bblp", &[0, 8], b"12345678"].concat());
    }

    #[test]
    fn reads_packets_whole_however_they_arrive() {
        // an answer to signing in, then a message of 200 bytes (its length takes two bytes), cut in odd places
        let mut body = vec![0, 5];
        body.extend_from_slice(b"a/b/c");
        body.extend(vec![b'x'; 200]);
        let mut all = vec![0x20, 2, 0, 0];
        all.extend(packet(0x30, &body));
        for cut in [1, 3, 5, 6, 40, all.len()] {
            let mut m = Mqtt::new(Pipe { from: Cursor::new(all[..cut].to_vec()), to: vec![] });
            let mut got = Vec::new();
            while let Some(p) = m.read().unwrap() {
                got.push(p);
            }
            m.s.from = Cursor::new(all[cut..].to_vec());
            while let Some(p) = m.read().unwrap() {
                got.push(p);
            }
            assert_eq!(got.len(), 2, "cut at {cut}");
            assert_eq!(got[0], Packet::ConnAck(0));
            assert_eq!(got[1], Packet::Publish { topic: "a/b/c".into(), payload: vec![b'x'; 200] });
        }
    }

    #[test]
    fn confirms_what_wants_confirming() {
        let mut body = vec![0, 1, b't', 0x12, 0x34];
        body.extend_from_slice(b"hi");
        let mut m = Mqtt::new(Pipe { from: Cursor::new(packet(0x32, &body)), to: vec![] });
        assert_eq!(m.read().unwrap(), Some(Packet::Publish { topic: "t".into(), payload: b"hi".to_vec() }));
        assert_eq!(m.s.to, vec![0x40, 2, 0x12, 0x34]);
        let mut m = Mqtt::new(Pipe { from: Cursor::new(vec![0x90, 3, 0, 1, 0x80]), to: vec![] });
        assert_eq!(m.read().unwrap(), Some(Packet::SubAck(0x80)));
    }
}
