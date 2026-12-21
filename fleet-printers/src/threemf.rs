//! Sliced 3MF files: a zip with the G-code of each build plate inside (Metadata/plate_1.gcode, ...).
//! This reads the zip's list of contents and hands out one plate's G-code.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

pub struct Entry {
    pub name: String,
    method: u16,
    packed: u64,
    pub size: u64,
    at: u64,
}

fn u16_at(b: &[u8], i: usize) -> Option<u64> {
    b.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as u64)
}

fn u32_at(b: &[u8], i: usize) -> Option<u64> {
    b.get(i..i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as u64)
}

const NOT_ZIP: &str = "That file is not a 3MF file Fleet can read.";

/// Where the zip's list of contents is (start, length, number of entries), from the file's last bytes.
fn locate(tail: &[u8], len: u64) -> Result<(u64, u64, u64), String> {
    let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..i + 4] == [0x50, 0x4B, 0x05, 0x06]).ok_or(NOT_ZIP)?;
    let (count, size, start) = (u16_at(tail, end + 10).ok_or(NOT_ZIP)?, u32_at(tail, end + 12).ok_or(NOT_ZIP)?, u32_at(tail, end + 16).ok_or(NOT_ZIP)?);
    if start == 0xFFFF_FFFF || size == 0xFFFF_FFFF || count == 0xFFFF || start + size > len || size > 64 << 20 {
        return Err("That 3MF file is too large for Fleet to read.".into());
    }
    Ok((start, size, count))
}

fn listed(dir: &[u8], count: u64) -> Result<Vec<Entry>, String> {
    let (mut out, mut i) = (Vec::new(), 0usize);
    while out.len() < count as usize && dir.get(i..i + 4) == Some(&[0x50, 0x4B, 0x01, 0x02]) {
        let get16 = |o| u16_at(dir, i + o).ok_or(NOT_ZIP);
        let get32 = |o| u32_at(dir, i + o).ok_or(NOT_ZIP);
        let (method, packed, size, at) = (get16(10)? as u16, get32(20)?, get32(24)?, get32(42)?);
        let (n, extra, comment) = (get16(28)? as usize, get16(30)? as usize, get16(32)? as usize);
        let name = String::from_utf8_lossy(dir.get(i + 46..i + 46 + n).ok_or(NOT_ZIP)?).to_string();
        out.push(Entry { name, method, packed, size, at });
        i += 46 + n + extra + comment;
    }
    Ok(out)
}

/// How much of a file's end is enough to find its list of contents, nearly always.
pub const TAIL: u64 = 96_000;

/// What is in the zip.
pub fn entries(f: &mut File) -> Result<Vec<Entry>, String> {
    let io = |_| NOT_ZIP.to_string();
    let len = f.metadata().map_err(io)?.len();
    // the list of contents is at the end, in front of a short record that says where it starts
    let mut tail = vec![0u8; len.min(TAIL) as usize];
    f.seek(SeekFrom::Start(len - tail.len() as u64)).map_err(io)?;
    f.read_exact(&mut tail).map_err(io)?;
    let (start, size, count) = locate(&tail, len)?;
    let mut dir = vec![0u8; size as usize];
    f.seek(SeekFrom::Start(start)).map_err(io)?;
    f.read_exact(&mut dir).map_err(io)?;
    listed(&dir, count)
}

/// The same from only the file's last bytes (as fetched from a printer) and its whole length.
pub fn entries_in(tail: &[u8], len: u64) -> Result<Vec<Entry>, String> {
    let (start, size, count) = locate(tail, len)?;
    let first = len.saturating_sub(tail.len() as u64);
    let dir = start.checked_sub(first).and_then(|a| tail.get(a as usize..(a + size) as usize)).ok_or("The file's list of contents is longer than what was fetched.")?;
    listed(dir, count)
}

/// The number in "Metadata/plate_3.gcode".
fn plate_of(name: &str) -> Option<u32> {
    let n = name.to_ascii_lowercase();
    n.strip_prefix("metadata/plate_")?.strip_suffix(".gcode")?.parse().ok()
}

/// The G-code of the plate that is wanted; without a wish (0), or if that plate is not sliced, the first that is.
pub fn plate(all: &[Entry], want: u32) -> Option<(u32, &Entry)> {
    let mut plates: Vec<(u32, &Entry)> = all.iter().filter_map(|e| Some((plate_of(&e.name)?, e))).collect();
    plates.sort_by_key(|p| p.0);
    plates.iter().find(|p| p.0 == want).or(plates.first()).map(|p| (p.0, p.1))
}

/// One entry's contents, unpacked as they are read.
pub fn open(mut f: File, e: &Entry) -> Result<Box<dyn Read + Send>, String> {
    let io = |_| NOT_ZIP.to_string();
    let mut head = [0u8; 30];
    f.seek(SeekFrom::Start(e.at)).map_err(io)?;
    f.read_exact(&mut head).map_err(io)?;
    if head[..4] != [0x50, 0x4B, 0x03, 0x04] {
        return Err(NOT_ZIP.into());
    }
    let skip = u16_at(&head, 26).unwrap_or(0) + u16_at(&head, 28).unwrap_or(0);
    f.seek(SeekFrom::Current(skip as i64)).map_err(io)?;
    let packed = f.take(e.packed);
    match e.method {
        0 => Ok(Box::new(packed)),
        8 => Ok(Box::new(flate2::read::DeflateDecoder::new(packed))),
        _ => Err("That 3MF file is packed in a way Fleet cannot read.".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A small zip, written by hand: each entry either stored or deflated.
    pub(crate) fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, data, deflate) in files {
            let packed = if *deflate {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(data).unwrap();
                z.finish().unwrap()
            } else {
                data.to_vec()
            };
            let at = out.len() as u32;
            let method: u16 = if *deflate { 8 } else { 0 };
            let common = |v: &mut Vec<u8>| {
                v.extend_from_slice(&[20, 0, 0, 0]);
                v.extend_from_slice(&method.to_le_bytes());
                v.extend_from_slice(&[0; 8]); // time, date, checksum (not looked at)
                v.extend_from_slice(&(packed.len() as u32).to_le_bytes());
                v.extend_from_slice(&(data.len() as u32).to_le_bytes());
                v.extend_from_slice(&(name.len() as u16).to_le_bytes());
            };
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            common(&mut out);
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);
            dir.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02, 20, 0]);
            common(&mut dir);
            dir.extend_from_slice(&[0; 12]);
            dir.extend_from_slice(&at.to_le_bytes());
            dir.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend_from_slice(&dir);
        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn finds_and_unpacks_a_plate() {
        let gcode = b"G1 X1 Y1 E1\n".repeat(500);
        let z = zip(&[("3D/3dmodel.model", b"<model/>", true), ("Metadata/plate_2.gcode", &gcode, true), ("Metadata/plate_2.png", b"png", false), ("Metadata/plate_4.gcode", b"G28\n", false)]);
        let path = std::env::temp_dir().join(format!("fleet-3mf-test-{}.3mf", crate::rand_hex(4)));
        std::fs::write(&path, &z).unwrap();
        let mut f = File::open(&path).unwrap();
        let all = entries(&mut f).unwrap();
        assert_eq!(all.len(), 4);
        // plate 1 is not there: the first sliced plate is taken
        let (n, e) = plate(&all, 1).unwrap();
        assert_eq!((n, e.size), (2, gcode.len() as u64));
        let mut got = Vec::new();
        open(File::open(&path).unwrap(), e).unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, gcode);
        let (n, e) = plate(&all, 4).unwrap();
        let mut got = Vec::new();
        open(File::open(&path).unwrap(), e).unwrap().read_to_end(&mut got).unwrap();
        assert_eq!((n, got.as_slice()), (4, &b"G28\n"[..]));
        // only the end of the file, as fetched from a printer
        let cut = z.len() - 300;
        assert_eq!(entries_in(&z[cut..], z.len() as u64).map(|a| plate(&a, 0).map(|p| p.0)), Ok(Some(2)));
        assert!(entries_in(&z[z.len() - 30..], z.len() as u64).is_err());
        std::fs::write(&path, b"this is no zip at all").unwrap();
        assert!(entries(&mut File::open(&path).unwrap()).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
