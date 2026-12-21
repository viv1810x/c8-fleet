//! Just enough FTP over TLS (the kind that is encrypted from the first byte) to look into a printer's
//! storage, fetch a file, send one and delete one.
use crate::tls::{self, Stream, Tls};
use std::{
    io::{BufRead, BufReader, Read, Write},
    sync::atomic::{AtomicU64, Ordering},
};

pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// seconds since 1970, 0 if the printer did not say
    pub time: u64,
}

pub struct Ftp {
    tls: Tls,
    ctl: BufReader<Stream>,
    /// file contents travel encrypted too (always asked for; a printer may say no)
    private: bool,
}

const LOST: &str = "The connection to the printer's storage was lost. Try again.";

/// A path as it may be said in a command: nothing that would start a second command.
fn clean(p: &str) -> Result<&str, String> {
    if p.contains(['\r', '\n', '\0']) {
        return Err("That name cannot be used on the printer.".into());
    }
    Ok(p)
}

/// Days since 1970 for a date (the usual civil-calendar arithmetic).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// "Dec 21 10:11" or "Dec 21 2025", as file lists give the time.
fn when(mon: &str, day: &str, rest: &str, now: u64) -> u64 {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let Some(m) = MONTHS.iter().position(|x| mon.to_ascii_lowercase().starts_with(x)) else { return 0 };
    let Ok(d) = day.parse::<i64>() else { return 0 };
    let m = m as i64 + 1;
    if let Some((h, mi)) = rest.split_once(':') {
        let (Ok(h), Ok(mi)) = (h.parse::<i64>(), mi.parse::<i64>()) else { return 0 };
        // no year is said for recent files: it is the latest year in which the date is not in the future
        let this_year = 1970 + (now / 31_556_952) as i64;
        for y in [this_year + 1, this_year, this_year - 1] {
            let t = days(y, m, d) * 86_400 + h * 3600 + mi * 60;
            if t <= now as i64 + 86_400 {
                return t.max(0) as u64;
            }
        }
        0
    } else {
        rest.parse::<i64>().map(|y| (days(y, m, d) * 86_400).max(0) as u64).unwrap_or(0)
    }
}

/// One line of a file list in the usual form: "-rw-r--r-- 1 root root 12345 Dec 21 10:11 a name.3mf".
pub fn parse_line(line: &str, now: u64) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let kind = line.chars().next()?;
    if !matches!(kind, '-' | 'd' | 'l') {
        return None;
    }
    // eight fields, then the name with whatever spaces it has
    let (mut fields, mut rest) = (Vec::new(), line);
    for _ in 0..8 {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = &rest[end..];
    }
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    let name = if kind == 'l' { name.split(" -> ").next().unwrap_or(name) } else { name };
    // (a printer may give whole paths here: the name is the last part)
    let name = name.trim_end_matches('/').rsplit('/').next().unwrap_or(name);
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(Entry { name: name.to_string(), dir: kind == 'd', size: fields[4].parse().unwrap_or(0), time: when(fields[5], fields[6], fields[7], now) })
}

impl Ftp {
    /// Connects and signs in. A password that is not accepted is `Err((true, ..))`.
    pub fn open(tls: &Tls, port: u16, user: &str, pass: &str) -> Result<Ftp, (bool, String)> {
        let s = tls.open(port, 20).map_err(|f| (false, f.msg))?;
        let mut f = Ftp { tls: tls.clone(), ctl: BufReader::new(s), private: false };
        let plain = |e: String| (false, e);
        let (code, text) = f.reply().map_err(plain)?;
        if code != 220 {
            return Err((false, format!("The printer's storage is not taking connections right now ({code} {text}).")));
        }
        let (code, _) = f.cmd(&format!("USER {}", clean(user).map_err(plain)?)).map_err(plain)?;
        if code == 331 {
            let (code, _) = f.cmd(&format!("PASS {}", clean(pass).map_err(plain)?)).map_err(plain)?;
            if code != 230 {
                return Err((true, "The printer did not accept the access code.".into()));
            }
        } else if code != 230 {
            return Err((true, "The printer did not accept the access code.".into()));
        }
        let _ = f.cmd("PBSZ 0").map_err(plain)?;
        f.private = f.cmd("PROT P").map_err(plain)?.0 == 200;
        let _ = f.cmd("TYPE I").map_err(plain)?;
        Ok(f)
    }

    /// One answer: its number and its (last) line.
    fn reply(&mut self) -> Result<(u32, String), String> {
        let mut line = String::new();
        for _ in 0..200 {
            line.clear();
            match self.ctl.read_line(&mut line) {
                Ok(0) | Err(_) => return Err(LOST.into()),
                Ok(_) => {}
            }
            let b = line.as_bytes();
            // "226 Done" ends an answer; "226-..." and other lines belong to a longer one
            if b.len() >= 4 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b' ' || b.len() == 5 && b[..3].iter().all(u8::is_ascii_digit) {
                return Ok((line[..3].parse().unwrap_or(0), line[3..].trim().to_string()));
            }
        }
        Err(LOST.into())
    }

    fn cmd(&mut self, c: &str) -> Result<(u32, String), String> {
        let s = self.ctl.get_mut();
        s.write_all(format!("{c}\r\n").as_bytes()).and_then(|_| s.flush()).map_err(|_| LOST.to_string())?;
        self.reply()
    }

    /// Opens the second connection that a list or a file travels over, and says what should travel.
    fn data(&mut self, what: &str) -> Result<Carrier, String> {
        let (code, text) = self.cmd("PASV")?;
        let port = if code == 227 {
            // "(h1,h2,h3,h4,p1,p2)": the address is the printer's own, the port is what matters
            let nums: Vec<u32> = text.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
            match nums.len() {
                n if n >= 6 => (nums[n - 2] * 256 + nums[n - 1]) as u16,
                _ => return Err("The printer's storage answered in a way Fleet does not understand.".into()),
            }
        } else {
            let (code, text) = self.cmd("EPSV")?;
            let port = text.split('|').nth(3).and_then(|p| p.parse::<u16>().ok());
            match (code, port) {
                (229, Some(p)) => p,
                _ => return Err("The printer's storage would not open a connection for the file.".into()),
            }
        };
        // the connection first, then the request; the greeting on it comes after the printer's go-ahead
        let tcp = self.tls.tcp(port, 30).map_err(|f| f.msg)?;
        let (code, text) = self.cmd(what)?;
        if !matches!(code, 125 | 150) {
            return Err(match code {
                550 | 450 | 553 => "The printer cannot find that, or will not let it be touched right now.".into(),
                552 | 452 => "The printer's storage is full.".into(),
                _ => format!("The printer's storage refused that ({code} {text})."),
            });
        }
        if self.private {
            Ok(Carrier::Private(Some(self.tls.greet(tcp).map_err(|f| f.msg)?)))
        } else {
            Ok(Carrier::Plain(tcp))
        }
    }

    /// After a list or a file has travelled: the printer says how it went.
    fn done(&mut self) -> Result<(), String> {
        let (code, text) = self.reply()?;
        if matches!(code, 226 | 250) {
            return Ok(());
        }
        Err(match code {
            552 | 452 => "The printer's storage is full.".into(),
            _ => format!("The printer's storage did not finish that ({code} {text})."),
        })
    }

    pub fn list(&mut self, dir: &str) -> Result<Vec<Entry>, String> {
        let dir = clean(dir)?;
        let mut c = self.data(&if dir.is_empty() || dir == "/" { "LIST".to_string() } else { format!("LIST {dir}") })?;
        let mut text = Vec::new();
        let read = c.all(&mut |b| {
            text.extend_from_slice(b);
            Ok(())
        });
        c.end();
        read?;
        self.done()?;
        let now = crate::now_secs();
        Ok(String::from_utf8_lossy(&text).lines().filter_map(|l| parse_line(l, now)).collect())
    }

    pub fn size(&mut self, path: &str) -> Option<u64> {
        match self.cmd(&format!("SIZE {}", clean(path).ok()?)) {
            Ok((213, n)) => n.trim().parse().ok(),
            _ => None,
        }
    }

    /// Fetches a file into `out`; returns its length.
    pub fn fetch(&mut self, path: &str, out: &mut dyn Write, got: &dyn Fn(u64)) -> Result<u64, String> {
        let mut c = self.data(&format!("RETR {}", clean(path)?))?;
        let mut n = 0u64;
        let res = c.all(&mut |b| {
            out.write_all(b).map_err(|_| "This device has no room to keep the file while it is read.".to_string())?;
            n += b.len() as u64;
            got(n);
            Ok(())
        });
        c.end();
        res?;
        self.done()?;
        Ok(n)
    }

    /// The last `n` bytes of a file (and its length), for printers that can start in the middle of one.
    pub fn tail(&mut self, path: &str, n: u64) -> Result<(Vec<u8>, u64), String> {
        let len = self.size(path).ok_or("The printer did not say how long the file is.")?;
        let from = len.saturating_sub(n);
        if from > 0 && self.cmd(&format!("REST {from}"))?.0 != 350 {
            return Err("The printer cannot hand out part of a file.".into());
        }
        let mut out = Vec::new();
        self.fetch(path, &mut out, &|_| {})?;
        if out.len() as u64 != len - from {
            return Err("The printer handed out something else than was asked for.".into());
        }
        Ok((out, len))
    }

    /// Sends a file; `sent` is kept up to date with how much has gone.
    pub fn store(&mut self, path: &str, src: &mut dyn Read, sent: &AtomicU64) -> Result<(), String> {
        let mut c = self.data(&format!("STOR {}", clean(path)?))?;
        let (mut buf, mut n) = (vec![0u8; 1 << 16], 0u64);
        let res = loop {
            match src.read(&mut buf) {
                Ok(0) => break Ok(()),
                Ok(k) => {
                    if c.write_all(&buf[..k]).is_err() {
                        break Err("The printer stopped taking the file. Its storage may be full.".to_string());
                    }
                    n += k as u64;
                    sent.store(n, Ordering::Relaxed);
                }
                Err(e) => break Err(format!("The file could not be read: {e}")),
            }
        };
        c.end();
        res?;
        self.done()
    }

    pub fn delete(&mut self, path: &str) -> Result<(), String> {
        match self.cmd(&format!("DELE {}", clean(path)?))? {
            (250, _) | (200, _) => Ok(()),
            (550, _) => Err("The printer cannot find that file, or will not delete it right now.".into()),
            (code, text) => Err(format!("The printer did not delete that ({code} {text}).")),
        }
    }

    /// Deletes a folder and what is in it.
    pub fn delete_dir(&mut self, path: &str, depth: u32) -> Result<(), String> {
        if depth > 6 {
            return Err("That folder goes too deep to delete from here.".into());
        }
        for e in self.list(path)? {
            let p = format!("{}/{}", path.trim_end_matches('/'), e.name);
            if e.dir {
                self.delete_dir(&p, depth + 1)?;
            } else {
                self.delete(&p)?;
            }
        }
        match self.cmd(&format!("RMD {}", clean(path)?))? {
            (250, _) | (200, _) => Ok(()),
            (code, text) => Err(format!("The printer did not delete that folder ({code} {text}).")),
        }
    }

    pub fn bye(mut self) {
        let _ = self.cmd("QUIT");
    }
}

/// The connection a list or a file travels over.
pub enum Carrier {
    Private(Option<Stream>),
    Plain(std::net::TcpStream),
}

impl Carrier {
    /// Reads all that comes, handing it on piece by piece.
    fn all(&mut self, each: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        let mut buf = vec![0u8; 1 << 16];
        loop {
            match self.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(k) => each(&buf[..k])?,
                // (a printer that hangs up without saying goodbye: what it says next tells whether all came)
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(_) => return Err(LOST.to_string()),
            }
        }
    }

    /// Says that this was all, so the printer knows the file is whole.
    fn end(&mut self) {
        match self {
            Carrier::Private(s) => {
                if let Some(s) = s.take() {
                    tls::finish(s);
                }
            }
            Carrier::Plain(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

impl Read for Carrier {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Carrier::Private(Some(s)) => s.read(b),
            Carrier::Private(None) => Ok(0),
            Carrier::Plain(s) => s.read(b),
        }
    }
}

impl Write for Carrier {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Carrier::Private(Some(s)) => s.write(b),
            Carrier::Private(None) => Err(std::io::ErrorKind::BrokenPipe.into()),
            Carrier::Plain(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Carrier::Private(Some(s)) => s.flush(),
            Carrier::Private(None) => Ok(()),
            Carrier::Plain(s) => s.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_file_lists() {
        // 2026-12-21 12:00:00 UTC
        let now = 1_797_854_400;
        let e = parse_line("-rw-rw-rw-   1 root  root     123456 Dec 21 10:11 My part (v2).gcode.3mf\r", now).unwrap();
        assert_eq!((e.name.as_str(), e.dir, e.size), ("My part (v2).gcode.3mf", false, 123456));
        assert_eq!(e.time, now - 3600 - 49 * 60);
        let d = parse_line("drwxr-xr-x 2 0 0 4096 Jan 05 2025 cache", now).unwrap();
        assert_eq!((d.name.as_str(), d.dir, d.time), ("cache", true, days(2025, 1, 5) as u64 * 86_400));
        // a date later in the year than today is last year's
        let old = parse_line("-rw-r--r-- 1 0 0 5 Dec 30 08:00 x.3mf", now).unwrap();
        assert_eq!(old.time, (days(2025, 12, 30) * 86_400 + 8 * 3600) as u64);
        // whole paths, as some printers give them
        assert_eq!(parse_line("-rw-r--r-- 1 0 0 5 Dec 01 08:00 /cache/a b.3mf", now).unwrap().name, "a b.3mf");
        assert!(parse_line("total 12", now).is_none() && parse_line("drwxr-xr-x 2 0 0 4096 Jan 05 2025 ..", now).is_none());
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2000, 3, 1), 11_017);
    }

    #[test]
    fn no_second_command_in_a_name() {
        assert!(clean("a\r\nDELE b").is_err() && clean("fine name.3mf").is_ok());
    }
}
