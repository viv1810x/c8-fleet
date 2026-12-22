//! Draws a model read by `gcode` as a picture: the part printed so far in colour, the layer being
//! printed bright, the rest as a faint outline. Two views: from the side and above (like looking at
//! the printer), or straight down onto the layer being printed. The first can be turned, tilted,
//! brought closer and moved (`Cam`), which is how the app lets the model be looked at from all sides.
//!
//! Layers are drawn bottom to top. Seen from above at an angle, anything higher always hides what
//! is lower at the same spot of the picture, so that order alone gives a correct solid look.
use crate::gcode::{mm, Model};

const BG: [u8; 3] = [15, 18, 23];
const GRID: [u8; 3] = [33, 39, 50];
const EDGE: [u8; 3] = [72, 82, 100];
const GHOST: [u8; 3] = [150, 160, 178];

/// From where the model is looked at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cam {
    /// straight down onto the layer being printed
    pub top: bool,
    /// turned round the upright axis, in degrees (45: the usual view, onto a corner)
    pub turn: f32,
    /// from how many degrees above the bed (30: the usual view)
    pub tilt: f32,
    /// how much closer than "all of it fits"
    pub zoom: f32,
    /// moved sideways and down, in widths and heights of the picture
    pub dx: f32,
    pub dy: f32,
    /// fit the ball round the model rather than its outline, so that turning it does not make it grow and shrink
    pub ball: bool,
}

impl Cam {
    pub const USUAL: Cam = Cam { top: false, turn: 45.0, tilt: 30.0, zoom: 1.0, dx: 0.0, dy: 0.0, ball: false };
    pub const TOP: Cam = Cam { top: true, ..Cam::USUAL };

    /// Kept within what the drawing can do: it draws bottom to top, which is right only seen from above.
    pub fn tidy(self) -> Cam {
        let ok = |v: f32, d: f32| if v.is_finite() { v } else { d };
        Cam { top: self.top, turn: ok(self.turn, 45.0).rem_euclid(360.0), tilt: ok(self.tilt, 30.0).clamp(8.0, 89.0), zoom: ok(self.zoom, 1.0).clamp(0.5, 8.0), dx: ok(self.dx, 0.0).clamp(-3.0, 3.0), dy: ok(self.dy, 0.0).clamp(-3.0, 3.0), ball: self.ball }
    }

    fn usual_angle(&self) -> bool {
        (self.turn - 45.0).abs() < 0.01 && (self.tilt - 30.0).abs() < 0.01
    }
}

/// The printed part of a picture, kept so the next picture only adds the layers that are new.
pub struct Cache {
    w: usize,
    h: usize,
    cam: Cam,
    color: [u8; 3],
    upto: usize,
    buf: Vec<u8>,
}

struct Pic<'a> {
    w: usize,
    h: usize,
    buf: &'a mut [u8],
}

impl Pic<'_> {
    #[inline]
    fn dot(&mut self, x: i32, y: i32, c: [u8; 3], alpha: u32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let i = (y as usize * self.w + x as usize) * 3;
        if alpha >= 255 {
            self.buf[i..i + 3].copy_from_slice(&c);
        } else {
            for k in 0..3 {
                self.buf[i + k] = ((self.buf[i + k] as u32 * (255 - alpha) + c[k] as u32 * alpha) / 255) as u8;
            }
        }
    }

    /// A line `t` pixels thick.
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: i32, c: [u8; 3], alpha: u32) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let n = dx.abs().max(dy.abs()).ceil().max(1.0);
        if n > 20_000.0 || !n.is_finite() {
            return;
        }
        let (sx, sy, flat) = (dx / n, dy / n, dx.abs() >= dy.abs());
        let (lo, hi) = (-(t - 1) / 2, t / 2);
        let (mut x, mut y) = (x0, y0);
        for _ in 0..=n as i32 {
            let (px, py) = (x.round() as i32, y.round() as i32);
            for o in lo..=hi {
                if flat {
                    self.dot(px, py + o, c, alpha);
                } else {
                    self.dot(px + o, py, c, alpha);
                }
            }
            x += sx;
            y += sy;
        }
    }
}

/// Where a point of the model lands in the picture.
struct View {
    top: bool,
    s: f32,
    ox: f32,
    oy: f32,
    // the turn (cosine, sine) and the tilt (sine, cosine)
    ca: f32,
    sa: f32,
    st: f32,
    ct: f32,
}

impl View {
    #[inline]
    fn flat(&self, x: f32, y: f32, z: f32) -> (f32, f32) {
        if self.top {
            (x, -y)
        } else {
            // turned round the upright axis, then looked at from above
            (x * self.ca - y * self.sa, -((x * self.sa + y * self.ca) * self.st + z * self.ct))
        }
    }

    fn fit(m: &Model, w: usize, h: usize, cam: &Cam) -> (View, [f32; 4]) {
        let pad = 6.0;
        let bed = [m.min[0] - pad, m.min[1] - pad, m.max[0] + pad, m.max[1] + pad];
        // the usual view: an eighth of a turn, from 30 degrees above (the numbers it has always been drawn with)
        let (ca, sa, st, ct) = if cam.usual_angle() {
            (0.7071, 0.7071, 0.5, 0.866)
        } else {
            let (a, t) = (cam.turn.to_radians(), cam.tilt.to_radians());
            (a.cos(), a.sin(), t.sin(), t.cos())
        };
        let mut v = View { top: cam.top, s: 1.0, ox: 0.0, oy: 0.0, ca, sa, st, ct };
        let (s, cx, cy);
        if cam.top || !cam.ball {
            // the bed and the model's height, as they land in the picture
            let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
            for &x in &[bed[0], bed[2]] {
                for &y in &[bed[1], bed[3]] {
                    for &z in &[0.0, m.top] {
                        let p = v.flat(x, y, z);
                        lo = [lo[0].min(p.0), lo[1].min(p.1)];
                        hi = [hi[0].max(p.0), hi[1].max(p.1)];
                    }
                }
            }
            s = ((w as f32 * 0.94) / (hi[0] - lo[0]).max(1.0)).min((h as f32 * 0.94) / (hi[1] - lo[1]).max(1.0));
            (cx, cy) = ((hi[0] + lo[0]) / 2.0, (hi[1] + lo[1]) / 2.0);
        } else {
            // the ball round the bed and the model: the same size from every side
            let r = ((bed[2] - bed[0]).powi(2) + (bed[3] - bed[1]).powi(2) + m.top.powi(2)).sqrt() / 2.0;
            s = (w.min(h) as f32 * 0.94) / (2.0 * r).max(1.0);
            (cx, cy) = v.flat((bed[0] + bed[2]) / 2.0, (bed[1] + bed[3]) / 2.0, m.top / 2.0);
        }
        v.s = s * cam.zoom;
        v.ox = w as f32 / 2.0 - cx * v.s + cam.dx * w as f32;
        v.oy = h as f32 / 2.0 - cy * v.s + cam.dy * h as f32;
        (v, bed)
    }

    #[inline]
    fn at(&self, x: f32, y: f32, z: f32) -> (f32, f32) {
        let p = self.flat(x, y, z);
        (p.0 * self.s + self.ox, p.1 * self.s + self.oy)
    }
}

fn shade(c: [u8; 3], f: f32) -> [u8; 3] {
    [(c[0] as f32 * f).min(255.0) as u8, (c[1] as f32 * f).min(255.0) as u8, (c[2] as f32 * f).min(255.0) as u8]
}

fn toward(c: [u8; 3], to: [u8; 3], f: f32) -> [u8; 3] {
    [(c[0] as f32 + (to[0] as f32 - c[0] as f32) * f) as u8, (c[1] as f32 + (to[1] as f32 - c[1] as f32) * f) as u8, (c[2] as f32 + (to[2] as f32 - c[2] as f32) * f) as u8]
}

fn bed(p: &mut Pic, v: &View, b: [f32; 4]) {
    let step = if (b[2] - b[0]).max(b[3] - b[1]) > 260.0 { 20.0 } else { 10.0 };
    let mut x = (b[0] / step).ceil() * step;
    while x < b[2] {
        let (a, c) = (v.at(x, b[1], 0.0), v.at(x, b[3], 0.0));
        p.line(a.0, a.1, c.0, c.1, 1, GRID, 255);
        x += step;
    }
    let mut y = (b[1] / step).ceil() * step;
    while y < b[3] {
        let (a, c) = (v.at(b[0], y, 0.0), v.at(b[2], y, 0.0));
        p.line(a.0, a.1, c.0, c.1, 1, GRID, 255);
        y += step;
    }
    let corners = [(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])];
    for i in 0..4 {
        let (a, c) = (v.at(corners[i].0, corners[i].1, 0.0), v.at(corners[(i + 1) % 4].0, corners[(i + 1) % 4].1, 0.0));
        p.line(a.0, a.1, c.0, c.1, 1, EDGE, 255);
    }
}

/// Draws the first `count` lines of one layer. `lit`: shade each line by its direction, which is
/// what makes walls and infill readable.
#[allow(clippy::too_many_arguments)]
fn layer(p: &mut Pic, v: &View, m: &Model, i: usize, count: usize, t: i32, c: [u8; 3], alpha: u32, lit: bool) {
    let l = &m.layers[i];
    let z = if v.top { 0.0 } else { l.z };
    let first = l.first as usize;
    for s in &m.segs[first..first + count.min(l.count as usize)] {
        let (x0, y0, x1, y1) = (mm(s[0]), mm(s[1]), mm(s[2]), mm(s[3]));
        let (a, b) = (v.at(x0, y0, z), v.at(x1, y1, z));
        let col = if lit {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = (dx * dx + dy * dy).sqrt().max(1e-6);
            shade(c, 0.66 + 0.34 * ((dx * 0.8 + dy * 0.6) / len).abs())
        } else {
            c
        };
        p.line(a.0, a.1, b.0, b.1, t, col, alpha);
    }
}

/// The picture as RGB bytes. `layer` is the layer being printed (layers before it are complete)
/// and `frac` how far through it the printer is; `layer` past the end shows the whole model.
pub fn rgb(m: &Model, layer_now: usize, frac: f32, w: usize, h: usize, cam: Cam, color: [u8; 3], cache: &mut Option<Cache>) -> Vec<u8> {
    let n = m.layers.len();
    let now = layer_now.min(n);
    let (cam, top) = (cam.tidy(), cam.top);
    let (v, plate) = View::fit(m, w, h, &cam);
    // (brought closer, the lines are drawn as wide as they are)
    let t = ((0.42 * v.s).round() as i32).clamp(1, if top || cam.zoom > 1.0 { 7 } else { 4 });
    if top {
        let mut buf = BG.repeat(w * h);
        let mut p = Pic { w, h, buf: &mut buf };
        bed(&mut p, &v, plate);
        let i = now.min(n.saturating_sub(1));
        if i > 0 {
            layer(&mut p, &v, m, i - 1, usize::MAX, t, [52, 60, 76], 255, false);
        }
        let done = if now >= n { m.layers[i].count as usize } else { (m.layers[i].count as f32 * frac.clamp(0.0, 1.0)).round() as usize };
        layer(&mut p, &v, m, i, usize::MAX, t, [96, 106, 124], 255, false);
        layer(&mut p, &v, m, i, done, t, toward(color, [255, 255, 255], 0.25), 255, true);
        return buf;
    }
    let fresh = !matches!(cache, Some(c) if c.w == w && c.h == h && c.cam == cam && c.color == color && c.upto <= now);
    if fresh {
        let mut buf = BG.repeat(w * h);
        bed(&mut Pic { w, h, buf: &mut buf }, &v, plate);
        *cache = Some(Cache { w, h, cam, color, upto: 0, buf });
    }
    let c = cache.as_mut().unwrap();
    {
        let mut p = Pic { w, h, buf: &mut c.buf };
        for i in c.upto..now {
            // darker at the bottom, and every other layer a touch lighter so the layers show
            let f = (0.7 + 0.3 * (i as f32 / n.max(1) as f32)) * if i % 2 == 0 { 1.0 } else { 0.94 };
            layer(&mut p, &v, m, i, usize::MAX, t, shade(color, f), 255, true);
        }
    }
    c.upto = now;
    let mut buf = c.buf.clone();
    let mut p = Pic { w, h, buf: &mut buf };
    if now < n {
        let done = (m.layers[now].count as f32 * frac.clamp(0.0, 1.0)).round() as usize;
        layer(&mut p, &v, m, now, done, t, toward(color, [255, 255, 255], 0.6), 255, true);
        // what is still to come: a faint outline, a few dozen layers of it at most
        let stride = ((n - now) / 48).max(1);
        let (mut i, mut last) = (now + 1, now);
        while i < n {
            layer(&mut p, &v, m, i, usize::MAX, 1, GHOST, 34, false);
            last = i;
            i += stride;
        }
        if last != n - 1 {
            layer(&mut p, &v, m, n - 1, usize::MAX, 1, GHOST, 34, false); // always the top, so the full height shows
        }
    }
    buf
}

/// The picture as a JPEG.
pub fn jpeg(m: &Model, layer_now: usize, frac: f32, w: usize, h: usize, cam: Cam, color: [u8; 3], cache: &mut Option<Cache>) -> Result<Vec<u8>, String> {
    let (w, h) = (w.clamp(64, 1600), h.clamp(64, 1600));
    let px = rgb(m, layer_now, frac, w, h, cam, color, cache);
    let mut out = Vec::with_capacity(96 * 1024);
    jpeg_encoder::Encoder::new(&mut out, 84).encode(&px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::parse;

    /// A hollow square tower: `layers` layers, 40 mm wide.
    pub fn tower(layers: usize) -> String {
        let mut s = String::from("M83\nG28\n");
        for i in 0..layers {
            s.push_str(&format!("G1 Z{:.2}\nG1 X80 Y80\nG1 X120 Y80 E1\nG1 X120 Y120 E1\nG1 X80 Y120 E1\nG1 X80 Y80 E1\n", 0.2 + i as f32 * 0.2));
        }
        s
    }

    fn lit(buf: &[u8]) -> usize {
        buf.chunks(3).filter(|p| p[2] > 150 && p[0] < 140).count()
    }

    const BLUE: [u8; 3] = [70, 140, 255];

    #[test]
    fn more_layers_printed_means_more_colour() {
        let m = parse(tower(100).as_bytes(), &|_| {}).unwrap();
        let mut c = None;
        let none = lit(&rgb(&m, 0, 0.0, 400, 400, Cam::USUAL, BLUE, &mut c));
        let half = lit(&rgb(&m, 50, 0.0, 400, 400, Cam::USUAL, BLUE, &mut c));
        let all = lit(&rgb(&m, 100, 0.0, 400, 400, Cam::USUAL, BLUE, &mut c));
        assert!(none < 40, "nothing printed, but {none} coloured pixels");
        assert!(half > 1500 && all > half + half / 2, "half {half}, all {all}");
        // going back down must not keep the layers above (the kept picture is thrown away)
        let again = lit(&rgb(&m, 50, 0.0, 400, 400, Cam::USUAL, BLUE, &mut c));
        assert_eq!(again, half);
        // and a picture built in one go is the same as one built layer by layer
        let mut one = None;
        assert_eq!(rgb(&m, 100, 0.0, 400, 400, Cam::USUAL, BLUE, &mut one), rgb(&m, 100, 0.0, 400, 400, Cam::USUAL, BLUE, &mut c));
    }

    /// Where the coloured part of a picture is: left, right, top, bottom.
    fn span(buf: &[u8], w: usize, h: usize) -> (usize, usize, usize, usize) {
        let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
        for (i, p) in buf.chunks(3).enumerate() {
            if p[2] > 150 && p[0] < 140 {
                let (x, y) = (i % w, i / w);
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
        (x0, x1, y0, y1)
    }

    #[test]
    fn the_model_fits_the_picture() {
        let m = parse(tower(300).as_bytes(), &|_| {}).unwrap();
        for (w, h) in [(300, 300), (640, 360), (200, 500)] {
            let (x0, x1, y0, y1) = span(&rgb(&m, 300, 0.0, w, h, Cam::USUAL, BLUE, &mut None), w, h);
            assert!(x0 > 2 && y0 > 2 && x1 < w - 3 && y1 < h - 3, "{w}x{h}: model spans {x0}..{x1}, {y0}..{y1}");
            assert!((y1 - y0) as f32 > h as f32 * 0.5 || (x1 - x0) as f32 > w as f32 * 0.5, "{w}x{h}: the model is drawn too small");
        }
    }

    /// A wall along x only, off the middle of nothing: it looks different from every side.
    fn wall(layers: usize) -> String {
        let mut s = String::from("M83\nG28\n");
        for i in 0..layers {
            s.push_str(&format!("G1 Z{:.2}\nG1 X60 Y100\nG1 X140 Y100 E1\nG1 X140 Y101 E1\nG1 X60 Y101 E1\nG1 X60 Y100 E1\n", 0.2 + i as f32 * 0.2));
        }
        s
    }

    #[test]
    fn the_model_can_be_looked_at_from_all_sides() {
        let m = parse(wall(100).as_bytes(), &|_| {}).unwrap();
        let (w, h) = (400, 400);
        let free = |turn: f32, tilt: f32| Cam { turn, tilt, ball: true, ..Cam::USUAL };
        // from every side it stays inside the picture, and the same size (it is fitted as a ball)
        for turn in [0.0, 45.0, 90.0, 135.0, 200.0, 315.0, 359.0] {
            for tilt in [10.0, 30.0, 60.0, 89.0] {
                let (x0, x1, y0, y1) = span(&rgb(&m, 100, 0.0, w, h, free(turn, tilt), BLUE, &mut None), w, h);
                assert!(x0 > 2 && y0 > 2 && x1 < w - 3 && y1 < h - 3 && x1 > x0, "turn {turn}, tilt {tilt}: spans {x0}..{x1}, {y0}..{y1}");
            }
        }
        // seen along the wall it is narrow, seen across it wide
        let (a0, a1, ..) = span(&rgb(&m, 100, 0.0, w, h, free(0.0, 30.0), BLUE, &mut None), w, h);
        let (b0, b1, ..) = span(&rgb(&m, 100, 0.0, w, h, free(90.0, 30.0), BLUE, &mut None), w, h);
        assert!(a1 - a0 > (b1 - b0) * 8, "across {}, along {}", a1 - a0, b1 - b0);
        // from higher up it is shorter
        let (.., lo0, lo1) = span(&rgb(&m, 100, 0.0, w, h, free(0.0, 15.0), BLUE, &mut None), w, h);
        let (.., hi0, hi1) = span(&rgb(&m, 100, 0.0, w, h, free(0.0, 80.0), BLUE, &mut None), w, h);
        assert!(lo1 - lo0 > (hi1 - hi0) * 2, "low {}, high {}", lo1 - lo0, hi1 - hi0);
        // closer is larger; moved right is further right
        let (z0, z1, ..) = span(&rgb(&m, 100, 0.0, w, h, Cam { zoom: 1.2, ..free(0.0, 30.0) }, BLUE, &mut None), w, h);
        let (closer, usual) = ((z1 - z0) as f32, (a1 - a0) as f32);
        assert!(closer > usual * 1.15 && closer < usual * 1.25, "closer {closer}, usual {usual}");
        let (p0, ..) = span(&rgb(&m, 100, 0.0, w, h, Cam { dx: 0.1, ..free(0.0, 30.0) }, BLUE, &mut None), w, h);
        assert!(p0 >= a0 + 35 && p0 <= a0 + 45, "moved {p0}, usual {a0}");
        // a kept picture is not reused for another side
        let mut c = None;
        let first = rgb(&m, 100, 0.0, w, h, free(20.0, 30.0), BLUE, &mut c);
        let other = rgb(&m, 100, 0.0, w, h, free(110.0, 30.0), BLUE, &mut c);
        assert_ne!(first, other);
        assert_eq!(other, rgb(&m, 100, 0.0, w, h, free(110.0, 30.0), BLUE, &mut None));
        // nonsense is brought back within what can be drawn
        let odd = Cam { turn: f32::NAN, tilt: -40.0, zoom: 1e9, dx: f32::INFINITY, dy: -99.0, ball: true, top: false }.tidy();
        assert!(odd.turn == 45.0 && odd.tilt == 8.0 && odd.zoom == 8.0 && odd.dx == 0.0 && odd.dy == -3.0, "{odd:?}");
    }

    #[test]
    fn top_view_shows_progress_through_the_layer() {
        let m = parse(tower(10).as_bytes(), &|_| {}).unwrap();
        let bright = |b: &[u8]| b.chunks(3).filter(|p| p[2] > 200).count();
        let a = bright(&rgb(&m, 5, 0.25, 300, 300, Cam::TOP, BLUE, &mut None));
        let b = bright(&rgb(&m, 5, 1.0, 300, 300, Cam::TOP, BLUE, &mut None));
        assert!(a > 50 && b > a * 3, "quarter {a}, whole {b}");
    }

    #[test]
    fn makes_a_jpeg() {
        let m = parse(tower(20).as_bytes(), &|_| {}).unwrap();
        let j = jpeg(&m, 10, 0.5, 320, 320, Cam::USUAL, BLUE, &mut None).unwrap();
        assert!(j.starts_with(&[0xFF, 0xD8]) && j.ends_with(&[0xFF, 0xD9]) && j.len() > 2000);
    }
}
