//! Reads G-code into layers of printed lines, for drawing the model.
//!
//! Only what lays down plastic is kept: moves that push filament while travelling in X or Y. Each
//! layer remembers where it starts and ends in the file, so "the printer has read this many bytes"
//! becomes "this layer, this far through it".
use std::io::{BufRead, BufReader, Read};

/// Positions are kept in steps of this many millimetres ...
pub const UNIT: f32 = 0.02;
/// ... after adding this, so that positions left of or in front of the origin still fit.
pub const OFFSET: f32 = 200.0;

/// Past this many lines the rest of the file is kept with less detail, then not at all.
const SOFT: usize = 1_500_000;
const HARD: usize = 3_000_000;

#[derive(Debug)]
pub struct Layer {
    pub z: f32,
    pub first: u32,
    pub count: u32,
    pub start: u64,
    pub end: u64,
}

#[derive(Debug)]
pub struct Model {
    pub layers: Vec<Layer>,
    /// x0, y0, x1, y1 of every printed line, in steps
    pub segs: Vec<[u16; 4]>,
    pub min: [f32; 2],
    pub max: [f32; 2],
    pub top: f32,
    pub simplified: bool,
}

pub fn mm(v: u16) -> f32 {
    v as f32 * UNIT - OFFSET
}

fn steps(v: f64) -> u16 {
    ((v as f32 + OFFSET) / UNIT).round().clamp(0.0, 65535.0) as u16
}

impl Model {
    /// The layer being printed once the printer has read `pos` bytes of the file, and how far
    /// through that layer it is (0 to 1).
    pub fn at_pos(&self, pos: u64) -> (usize, f32) {
        if self.layers.is_empty() || pos <= self.layers[0].start {
            return (0, 0.0);
        }
        let i = self.layers.partition_point(|l| l.start <= pos) - 1;
        let l = &self.layers[i];
        if pos >= l.end {
            return (i, 1.0);
        }
        (i, (pos - l.start) as f32 / (l.end - l.start).max(1) as f32)
    }

    /// The part of the file that holds the printing (first layer's start to last layer's end).
    pub fn span(&self) -> (u64, u64) {
        match (self.layers.first(), self.layers.last()) {
            (Some(a), Some(b)) => (a.start, b.end),
            _ => (0, 0),
        }
    }
}

struct Build {
    m: Model,
    /// where the pen is, in mm
    x: f64,
    y: f64,
    z: f64,
    e: f64,
    abs: bool,
    abs_e: bool,
    /// the start of the line being collected, and its end so far if it is still too short to keep
    anchor: Option<(f64, f64)>,
    pending: Option<(f64, f64)>,
    layer_z: Option<f64>,
    min_len: f64,
}

impl Build {
    fn keep(&mut self, a: (f64, f64), b: (f64, f64)) {
        if self.m.segs.len() >= HARD {
            self.m.simplified = true;
            return;
        }
        if self.m.segs.len() == SOFT {
            self.min_len *= 3.0;
            self.m.simplified = true;
        }
        let s = [steps(a.0), steps(a.1), steps(b.0), steps(b.1)];
        if s[0] == s[2] && s[1] == s[3] {
            return;
        }
        for p in [a, b] {
            self.m.min[0] = self.m.min[0].min(p.0 as f32);
            self.m.min[1] = self.m.min[1].min(p.1 as f32);
            self.m.max[0] = self.m.max[0].max(p.0 as f32);
            self.m.max[1] = self.m.max[1].max(p.1 as f32);
        }
        self.m.segs.push(s);
        if let Some(l) = self.m.layers.last_mut() {
            l.count += 1;
        }
    }

    /// The printed path stops here (a travel move, a new layer, the end): keep what was still waiting.
    fn lift(&mut self) {
        if let (Some(a), Some(b)) = (self.anchor, self.pending) {
            self.keep(a, b);
        }
        self.anchor = None;
        self.pending = None;
    }

    /// A move to (x, y) at the current height; `printing`: it lays down plastic.
    fn go(&mut self, x: f64, y: f64, printing: bool, at: u64) {
        let from = (self.x, self.y);
        self.x = x;
        self.y = y;
        if !printing || (from.0 == x && from.1 == y) {
            if !printing {
                self.lift();
            }
            return;
        }
        // a new height that is printed at is a new layer (a nozzle that only hops up to travel is not)
        if self.layer_z.map_or(true, |lz| (self.z - lz).abs() >= 0.04) {
            self.lift();
            if let Some(l) = self.m.layers.last_mut() {
                l.end = at;
            }
            self.m.layers.push(Layer { z: self.z as f32, first: self.m.segs.len() as u32, count: 0, start: at, end: at });
            self.layer_z = Some(self.z);
            self.m.top = self.m.top.max(self.z as f32);
        }
        let a = *self.anchor.get_or_insert(from);
        let d = ((x - a.0).powi(2) + (y - a.1).powi(2)).sqrt();
        if d >= self.min_len {
            self.keep(a, (x, y));
            self.anchor = Some((x, y));
            self.pending = None;
        } else {
            self.pending = Some((x, y));
        }
    }
}

/// The letter-number words of one line, comment removed. Returns how many there are.
fn words(line: &[u8], out: &mut [(u8, f64); 12]) -> usize {
    let line = match line.iter().position(|&b| b == b';') {
        Some(i) => &line[..i],
        None => line,
    };
    let (mut n, mut i) = (0, 0);
    while i < line.len() && n < out.len() {
        let c = line[i].to_ascii_uppercase();
        i += 1;
        if !c.is_ascii_uppercase() {
            continue;
        }
        let s = i;
        while i < line.len() && (line[i].is_ascii_digit() || matches!(line[i], b'.' | b'-' | b'+')) {
            i += 1;
        }
        if c == b'N' && n == 0 {
            continue; // a line number
        }
        let v = std::str::from_utf8(&line[s..i]).ok().and_then(|t| t.parse::<f64>().ok());
        match v {
            Some(v) => {
                out[n] = (c, v);
                n += 1;
            }
            None if s == i && n > 0 => {
                // a letter without a number after a command (as in "G28 X Y"): a flag, not a value
                out[n] = (c, f64::NAN);
                n += 1;
            }
            None => {}
        }
    }
    n
}

/// Reads a whole file. `progress` is told how many bytes have been read, every now and then.
pub fn parse(src: impl Read, progress: &dyn Fn(u64)) -> Result<Model, String> {
    let mut r = BufReader::with_capacity(1 << 16, src);
    let mut b = Build {
        m: Model { layers: Vec::new(), segs: Vec::new(), min: [f32::MAX; 2], max: [f32::MIN; 2], top: 0.0, simplified: false },
        x: 0.0,
        y: 0.0,
        z: 0.0,
        e: 0.0,
        abs: true,
        abs_e: true,
        anchor: None,
        pending: None,
        layer_z: None,
        min_len: 0.2,
    };
    let (mut line, mut at, mut told) = (Vec::with_capacity(128), 0u64, 0u64);
    let mut w = [(0u8, 0f64); 12];
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line).map_err(|e| format!("The file could not be read: {e}"))?;
        if n == 0 {
            break;
        }
        if at == 0 && line.starts_with(b"GCDE") {
            return Err("This file is binary G-code, which Fleet cannot draw yet. The print itself is not affected.".into());
        }
        let here = at;
        at += n as u64;
        if at - told > 262_144 {
            told = at;
            progress(at);
        }
        let k = words(&line, &mut w);
        if k == 0 {
            continue;
        }
        let get = |c: u8| w[..k].iter().skip(1).find(|x| x.0 == c).map(|x| x.1).filter(|v| !v.is_nan());
        match (w[0].0, w[0].1 as i64) {
            (b'G', g @ 0..=3) if w[0].1.fract() == 0.0 => {
                let rel = |cur: f64, v: Option<f64>, abs: bool| v.map_or(cur, |v| if abs { v } else { cur + v });
                let (x, y) = (rel(b.x, get(b'X'), b.abs), rel(b.y, get(b'Y'), b.abs));
                let z = rel(b.z, get(b'Z'), b.abs);
                let printing = match get(b'E') {
                    Some(e) if b.abs_e => {
                        let more = e > b.e + 1e-6;
                        b.e = e;
                        more
                    }
                    Some(e) => e > 1e-6,
                    None => false,
                };
                if z != b.z {
                    b.z = z;
                }
                if g >= 2 {
                    if let (Some(i), Some(j)) = (get(b'I').or(Some(0.0)), get(b'J').or(Some(0.0))) {
                        if i != 0.0 || j != 0.0 {
                            let (cx, cy) = (b.x + i, b.y + j);
                            let rad = (i * i + j * j).sqrt();
                            let (a0, a1) = ((b.y - cy).atan2(b.x - cx), (y - cy).atan2(x - cx));
                            let tau = std::f64::consts::TAU;
                            let mut sweep = if g == 2 { a0 - a1 } else { a1 - a0 };
                            while sweep <= 1e-9 {
                                sweep += tau;
                            }
                            let parts = ((sweep / 0.17).ceil() as usize).clamp(2, 72);
                            for s in 1..parts {
                                let a = if g == 2 { a0 - sweep * s as f64 / parts as f64 } else { a0 + sweep * s as f64 / parts as f64 };
                                b.go(cx + rad * a.cos(), cy + rad * a.sin(), printing, here);
                            }
                        }
                    }
                }
                b.go(x, y, printing, here);
            }
            (b'G', 90) => b.abs = true,
            (b'G', 91) => b.abs = false,
            (b'G', 92) => {
                if let Some(e) = get(b'E') {
                    b.e = e;
                }
                if let Some(v) = get(b'X') {
                    b.x = v;
                }
                if let Some(v) = get(b'Y') {
                    b.y = v;
                }
                if let Some(v) = get(b'Z') {
                    b.z = v;
                }
                if k == 1 {
                    b.e = 0.0;
                }
            }
            (b'M', 82) => b.abs_e = true,
            (b'M', 83) => b.abs_e = false,
            _ => {}
        }
    }
    b.lift();
    if let Some(l) = b.m.layers.last_mut() {
        l.end = at;
    }
    // layers that ended up without a line (only moves too short to keep) would only confuse the count
    b.m.layers.retain(|l| l.count > 0);
    if b.m.segs.is_empty() {
        return Err("There are no printing moves in this file, so there is no model to draw.".into());
    }
    progress(at);
    Ok(b.m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Model {
        parse(s.as_bytes(), &|_| {}).unwrap()
    }

    const TWO: &str = "; a square, two layers\nG28\nM82\nG92 E0\nG1 Z0.2 F600\nG1 X10 Y10 F3000\nG1 X20 Y10 E1\nG1 X20 Y20 E2\nG1 X10 Y20 E3\nG1 X10 Y10 E4\nG1 Z0.6\nG1 X50 Y50\nG1 Z0.4\nG1 X10 Y10\nG1 X20 Y10 E5\nG1 X20 Y20 E6\n";

    #[test]
    fn layers_and_lines() {
        let m = read(TWO);
        assert_eq!(m.layers.len(), 2);
        assert_eq!(m.layers[0].count, 4);
        assert_eq!(m.layers[1].count, 2);
        assert!((m.layers[0].z - 0.2).abs() < 1e-6 && (m.layers[1].z - 0.4).abs() < 1e-6);
        assert_eq!(m.segs.len(), 6);
        assert_eq!((mm(m.segs[0][0]), mm(m.segs[0][1]), mm(m.segs[0][2]), mm(m.segs[0][3])), (10.0, 10.0, 20.0, 10.0));
        assert_eq!((m.min, m.max), ([10.0, 10.0], [20.0, 20.0]));
        assert!((m.top - 0.4).abs() < 1e-6, "a hop to 0.6 without printing is not a layer");
    }

    #[test]
    fn position_in_the_file_gives_the_layer() {
        let m = read(TWO);
        let (a, b) = (m.layers[0].start, m.layers[1].start);
        assert_eq!(m.layers[0].end, b);
        assert_eq!(m.layers[1].end, TWO.len() as u64);
        assert_eq!(m.at_pos(0), (0, 0.0));
        assert_eq!(m.at_pos(a).0, 0);
        let (l, f) = m.at_pos((a + b) / 2);
        assert!(l == 0 && f > 0.3 && f < 0.7);
        assert_eq!(m.at_pos(b).0, 1);
        assert_eq!(m.at_pos(TWO.len() as u64 + 5), (1, 1.0));
    }

    #[test]
    fn relative_extrusion_and_relative_moves() {
        let m = read("M83\nG1 Z0.3\nG1 X0 Y0\nG91\nG1 X5 E0.2\nG1 Y5 E0.2\nG1 X-5 E-0.5\nG90\nG1 X0 Y0 E0.2\n");
        assert_eq!(m.segs.len(), 3, "the retracting move prints nothing");
        assert_eq!((mm(m.segs[1][2]), mm(m.segs[1][3])), (5.0, 5.0));
    }

    #[test]
    fn arcs_become_short_lines() {
        // a half circle of radius 10 from (0,0) to (20,0), counter-clockwise it bulges down
        let m = read("M83\nG1 Z0.2\nG1 X0 Y0\nG3 X20 Y0 I10 J0 E2\n");
        assert!(m.segs.len() >= 10);
        assert!(m.min[1] < -9.9 && m.min[1] > -10.1, "lowest point {}", m.min[1]);
        let m = read("M83\nG1 Z0.2\nG1 X0 Y0\nG2 X20 Y0 I10 J0 E2\n");
        assert!(m.max[1] > 9.9 && m.max[1] < 10.1, "clockwise it bulges up: {}", m.max[1]);
    }

    #[test]
    fn tiny_moves_are_joined_but_not_lost() {
        let mut s = String::from("M83\nG1 Z0.2\nG1 X0 Y0\n");
        for i in 1..=100 {
            s.push_str(&format!("G1 X{:.2} E0.01\n", i as f64 * 0.05));
        }
        let m = read(&s);
        assert!(m.segs.len() >= 20 && m.segs.len() <= 26, "{} lines", m.segs.len());
        assert!((m.max[0] - 5.0).abs() < 0.03, "the path still ends at 5 mm: {}", m.max[0]);
    }

    #[test]
    fn odd_files() {
        assert!(parse(&b"GCDE\x01\x00\x00\x00"[..], &|_| {}).unwrap_err().contains("binary"));
        assert!(parse(&b"G28\nG1 X10 Y10\nM104 S200\n"[..], &|_| {}).unwrap_err().contains("no printing moves"));
        // line numbers, no spaces, lower case, Windows line ends
        let m = read("N1 G1Z0.2\r\nN2 g1x10y0e1\r\nN3 G1 X10 Y10 E2 ; comment X99\r\n");
        assert_eq!(m.segs.len(), 2);
        assert_eq!(m.max, [10.0, 10.0]);
    }
}
