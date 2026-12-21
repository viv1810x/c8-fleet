//! Screen sharing and remote input on Windows.
//! Pictures: the screen is read with Desktop Duplication (GDI where that is not available), shrunk
//! and packed as JPEG here.
//! Input: SendInput, the same call a real mouse and keyboard driver ends up in.
//!
//! The agent runs as the signed-in user, so it sees what that user sees. Windows keeps the sign-in
//! screen, the lock screen and "Do you want to allow this app" prompts on a separate, protected
//! desktop that no ordinary program can see or click; those are out of reach here.
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex};
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::{HMODULE, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Frame {
    pub mon: u8,
    pub w: u16,
    pub h: u16,
    pub jpeg: Vec<u8>,
}

/// One monitor: where it sits on the Windows desktop and its size, in real pixels.
#[derive(Clone, Debug)]
pub struct Mon {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

unsafe extern "system" fn on_monitor(_m: HMONITOR, _dc: HDC, r: *mut RECT, out: LPARAM) -> BOOL {
    let list = &mut *(out.0 as *mut Vec<Mon>);
    if !r.is_null() {
        let r = *r;
        if r.right > r.left && r.bottom > r.top {
            list.push(Mon { x: r.left, y: r.top, w: (r.right - r.left) as u32, h: (r.bottom - r.top) as u32 });
        }
    }
    BOOL(1)
}

fn displays() -> Vec<Mon> {
    let mut list: Vec<Mon> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(on_monitor), LPARAM(&mut list as *mut Vec<Mon> as isize));
    }
    list
}

// ---------------------------------------------------------------- session
pub struct Run {
    pub mons: Vec<Mon>,
    cur: AtomicUsize,
    pub frames: broadcast::Sender<Arc<Frame>>,
    last: Arc<std::sync::Mutex<Vec<Option<Arc<Frame>>>>>,
    /// one "stop" switch per running capture thread
    loops: Mutex<Vec<Arc<AtomicBool>>>,
    params: std::sync::Mutex<(u32, u32, u32)>,
    view: std::sync::Mutex<Option<usize>>,
    input: std::sync::Mutex<Input>,
}

#[derive(Default)]
struct Input {
    /// Ctrl, Alt, the Windows key or Shift held: 1 Ctrl, 2 Alt, 4 Windows, 8 Shift
    mods: u8,
    /// parts of a wheel step not sent yet
    wheel: (f64, f64),
}

static RUN: Mutex<Option<(Arc<Run>, usize)>> = Mutex::const_new(None);

/// Nothing to forget on Windows: there is no permission to give back.
pub fn forget() {}

pub async fn acquire(maxw: u32, fps: u32, quality: u32) -> Result<Arc<Run>, String> {
    let mut g = RUN.lock().await;
    if let Some((r, n)) = g.as_mut() {
        *n += 1;
        return Ok(r.clone());
    }
    let run = Arc::new(start(maxw.clamp(320, 3840), fps.clamp(1, 30), quality.clamp(20, 95)).await?);
    *g = Some((run.clone(), 1));
    Ok(run)
}

/// Gives back a capture got from `acquire`.
pub async fn release(run: &Arc<Run>) {
    let mut g = RUN.lock().await;
    let done = match g.as_mut() {
        Some((r, n)) if Arc::ptr_eq(r, run) => {
            *n = n.saturating_sub(1);
            *n == 0
        }
        _ => false,
    };
    if done {
        if let Some((r, _)) = g.take() {
            r.stop_loops().await;
        }
    }
}

const NO_PICTURE: &str = "Windows did not give a picture of the screen. If the PC is locked or at the sign-in screen, unlock it at the PC first: \
                          Fleet cannot see the Windows lock screen.";

async fn start(maxw: u32, fps: u32, quality: u32) -> Result<Run, String> {
    let mut mons = displays();
    if mons.is_empty() {
        return Err("This PC has no screen to share. Plug in a monitor (or an HDMI dummy plug) and try again.".into());
    }
    mons.sort_by_key(|m| (m.x, m.y));
    let n = mons.len();
    let (tx, _) = broadcast::channel(8);
    let run = Run {
        mons,
        cur: AtomicUsize::new(0),
        frames: tx,
        last: Arc::new(std::sync::Mutex::new(vec![None; n])),
        loops: Mutex::new(Vec::new()),
        params: std::sync::Mutex::new((maxw, fps, quality)),
        view: std::sync::Mutex::new(None),
        input: std::sync::Mutex::new(Input::default()),
    };
    let mut probe = run.frames.subscribe();
    run.set_view(if n > 1 { None } else { Some(0) }, None).await?;
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match probe.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return true,
                Err(_) => return false,
            }
        }
    })
    .await;
    if !matches!(got, Ok(true)) {
        run.stop_loops().await;
        return Err(NO_PICTURE.into());
    }
    Ok(run)
}

// ---------------------------------------------------------------- pictures
//
// One picture goes through four steps, each timed (see `Stats` and `fleet-agent bench`):
//   read    get the monitor's pixels: Desktop Duplication (the graphics card hands over the finished
//           desktop, and says when it changed) or, where that is not available, a GDI copy
//   shrink  average them down to the size the app asked for
//   pointer draw the mouse pointer on top (neither way of reading includes it)
//   pack    JPEG

/// A picture in memory that GDI can also draw on: BGRA, top row first.
struct Canvas {
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Canvas> {
        unsafe {
            let mem = CreateCompatibleDC(None);
            if mem.is_invalid() {
                return None;
            }
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h; // top row first
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(mem);
                    return None;
                }
            };
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            Some(Canvas { mem, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    fn len(&self) -> usize {
        self.w as usize * self.h as usize * 4
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.len()) }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len()) }
    }

    /// Draws the mouse pointer where it is on monitor `m` (the canvas shows that monitor, maybe smaller).
    fn draw_pointer(&self, m: &Mon) {
        unsafe {
            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 && !ci.hCursor.is_invalid() {
                let icon = HICON(ci.hCursor.0);
                let mut ii = ICONINFO::default();
                if GetIconInfo(icon, &mut ii).is_ok() {
                    let x = ((ci.ptScreenPos.x - m.x) as i64 * self.w as i64 / m.w.max(1) as i64) as i32 - ii.xHotspot as i32;
                    let y = ((ci.ptScreenPos.y - m.y) as i64 * self.h as i64 / m.h.max(1) as i64) as i32 - ii.yHotspot as i32;
                    if x > -64 && y > -64 && x < self.w && y < self.h {
                        let _ = DrawIconEx(self.mem, x, y, icon, 0, 0, 0, None, DI_NORMAL);
                    }
                    if !ii.hbmMask.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
                    }
                    if !ii.hbmColor.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
                    }
                }
            }
            let _ = GdiFlush();
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.mem);
        }
    }
}

/// Reading the screen the old way: GDI copies the monitor into memory. Works everywhere, but
/// Windows needs tens of milliseconds for it on a real graphics card.
struct GdiSource {
    screen: HDC,
    full: Canvas,
    m: Mon,
}

impl GdiSource {
    fn new(m: &Mon) -> Option<GdiSource> {
        let full = Canvas::new(m.w as i32, m.h as i32)?;
        let screen = unsafe { GetDC(None) };
        if screen.is_invalid() {
            return None;
        }
        Some(GdiSource { screen, full, m: m.clone() })
    }

    /// False when Windows refuses, which is what happens while the PC is locked.
    fn grab(&mut self) -> bool {
        unsafe {
            let ok = BitBlt(self.full.mem, 0, 0, self.full.w, self.full.h, Some(self.screen), self.m.x, self.m.y, SRCCOPY | CAPTUREBLT).is_ok();
            let _ = GdiFlush();
            ok
        }
    }
}

impl Drop for GdiSource {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.screen);
        }
    }
}

/// Reading the screen the fast way: Desktop Duplication. Windows hands over the composed desktop
/// as a texture on the graphics card and tells us when something changed.
struct Dup {
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    w: usize,
    h: usize,
    /// how long the last copy from the graphics card took
    took: Duration,
}

impl Dup {
    fn open(m: &Mon) -> Result<Dup, String> {
        let err = |what: &str, e: windows::core::Error| format!("{what}: {} ({:#x})", e.message(), e.code().0);
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| err("DXGI", e))?;
            let mut ai = 0;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                ai += 1;
                let mut oi = 0;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    oi += 1;
                    let Ok(d) = output.GetDesc() else { continue };
                    let r = d.DesktopCoordinates;
                    if r.left != m.x || r.top != m.y || (r.right - r.left) as u32 != m.w || (r.bottom - r.top) as u32 != m.h {
                        continue;
                    }
                    let (mut device, mut ctx) = (None, None);
                    D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))
                        .map_err(|e| err("Direct3D", e))?;
                    let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (device.ok_or("no Direct3D device")?, ctx.ok_or("no Direct3D context")?);
                    let out1: IDXGIOutput1 = output.cast().map_err(|e| err("output", e))?;
                    let dup = out1.DuplicateOutput(&device).map_err(|e| err("duplication", e))?;
                    let dd = dup.GetDesc();
                    if dd.Rotation != DXGI_MODE_ROTATION_IDENTITY && dd.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                        return Err("the monitor is rotated".into());
                    }
                    if dd.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                        return Err(format!("unexpected pixel format {}", dd.ModeDesc.Format.0));
                    }
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: dd.ModeDesc.Width,
                        Height: dd.ModeDesc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: dd.ModeDesc.Format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    device.CreateTexture2D(&desc, None, Some(&mut staging)).map_err(|e| err("texture", e))?;
                    return Ok(Dup { ctx, dup, staging: staging.ok_or("no texture")?, w: dd.ModeDesc.Width as usize, h: dd.ModeDesc.Height as usize, took: Duration::ZERO });
                }
            }
        }
        Err("no graphics output for this monitor".into())
    }

    /// Waits up to `wait_ms` for the desktop to change. Ok(true): `f(pixels, bytes per row)` was
    /// called with the new picture. Ok(false): nothing new (or only the pointer moved, unless
    /// `always`). Err: Windows took the duplication away (screen mode change, lock, a protected
    /// prompt); open a new one.
    fn next(&mut self, wait_ms: u32, always: bool, f: &mut dyn FnMut(*const u8, usize)) -> windows::core::Result<bool> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dup.AcquireNextFrame(wait_ms, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                Err(e) => return Err(e),
            }
            let r = (|| -> windows::core::Result<bool> {
                if info.LastPresentTime == 0 && !always {
                    return Ok(false); // only the pointer moved
                }
                let Some(res) = res else { return Ok(false) };
                let t = Instant::now();
                let tex: ID3D11Texture2D = res.cast()?;
                self.ctx.CopyResource(&self.staging, &tex);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                self.took = t.elapsed();
                if !map.pData.is_null() {
                    f(map.pData as *const u8, map.RowPitch as usize);
                }
                self.ctx.Unmap(&self.staging, 0);
                Ok(!map.pData.is_null())
            })();
            let _ = self.dup.ReleaseFrame();
            r
        }
    }
}

/// Shrinks a BGRA picture: every output pixel is the average of the source area it covers, so text
/// stays readable at any ratio. Never enlarges. Done in two steps per output row: the source rows
/// it covers are blended into one full-width row, which is then blended sideways.
struct Scaler {
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    xs: Taps,
    ys: Taps,
    /// the source rows of one output row blended into one
    line: Vec<u8>,
    /// for blending more than four rows: their weighted sum, colour x 256
    acc: Vec<u16>,
}

/// For each output pixel (or row): the first source pixel it uses, and how much each of the next
/// `t` source pixels counts. The weights of one output pixel add up to exactly 256, so a flat
/// colour stays exactly that colour.
struct Taps {
    /// how many source pixels there are
    src: usize,
    t: usize,
    first: Vec<u32>,
    w: Vec<u16>,
}

fn taps(src: usize, dst: usize) -> Taps {
    const S: u64 = 1 << 16; // positions are counted in 1/65536 of a source pixel
    let edge = |i: u64| i * src as u64 * S / dst as u64;
    let spans: Vec<(u64, u64)> = (0..dst as u64).map(|i| (edge(i), edge(i + 1).max(edge(i) + 1))).collect();
    let count = |a: u64, b: u64| ((b - 1) / S - a / S + 1) as usize;
    let mut t = spans.iter().map(|&(a, b)| count(a, b)).max().unwrap_or(1).min(src);
    if t % 2 == 1 && t < src {
        t += 1; // an even number suits the fast sideways blend, which takes source pixels in pairs
    }
    let mut first = Vec::with_capacity(dst);
    let mut w = vec![0u16; dst * t];
    for (i, &(a, b)) in spans.iter().enumerate() {
        let (f, n) = ((a / S) as usize, count(a, b));
        // every output pixel reads t source pixels; near the right edge start earlier and leave
        // the extra ones at weight 0, so reading never leaves the picture
        let shift = (f + t).saturating_sub(src);
        let mut done = 0u64;
        for k in 0..n {
            let end = ((f + k + 1) as u64 * S).min(b); // where source pixel k of this span ends
            let upto = (end - a) * 256 / (b - a);
            w[i * t + shift + k] = (upto - done) as u16;
            done = upto;
        }
        first.push((f - shift) as u32);
    }
    assert!(first.iter().all(|&f| f as usize + t <= src) && w.len() == first.len() * t);
    Taps { src, t, first, w }
}

/// Blends T rows into one: out = (sum of row x weight) / 256. A plain loop over whole rows, which
/// the compiler turns into wide instructions.
fn blend<const T: usize>(rows: [&[u8]; T], w: [u16; T], out: &mut [u8]) {
    let n = out.len();
    let rows: [&[u8]; T] = rows.map(|r| &r[..n]);
    for i in 0..n {
        let mut a = 0u16;
        for k in 0..T {
            a = a.wrapping_add(rows[k][i] as u16 * w[k]);
        }
        out[i] = (a.wrapping_add(128) >> 8) as u8;
    }
}

/// One output row from the blended source row `line`.
fn sideways(xs: &Taps, line: &[u8], out: &mut [u8]) {
    let t = xs.t;
    assert!(out.len() / 4 <= xs.first.len() && line.len() >= xs.src * 4);
    #[cfg(target_arch = "x86_64")]
    if t % 2 == 0 {
        // SSE2 is part of every 64-bit x86 processor
        unsafe { sideways_sse2(xs, line, out) };
        return;
    }
    // blue and red share one number (bits 0-15 and 16-31), green has its own
    for ((px, &f), ws) in out.chunks_exact_mut(4).zip(xs.first.iter()).zip(xs.w.chunks_exact(t)) {
        let from = &line[f as usize * 4..(f as usize + t) * 4];
        let (mut br, mut g) = (0u32, 0u32);
        for (p, &w) in from.chunks_exact(4).zip(ws) {
            let p = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            br += (p & 0x00FF_00FF) * w as u32;
            g += ((p >> 8) & 0xFF) * w as u32;
        }
        let v = (((br + 0x0080_0080) >> 8) & 0x00FF_00FF) | ((g + 0x80) & 0xFF00) | 0xFF00_0000;
        px.copy_from_slice(&v.to_le_bytes());
    }
}

/// The same with SSE2, two source pixels at a time.
///
/// Safety: needs what `taps` guarantees (first + t <= src for every output pixel, t weights each)
/// and what `sideways` checks (line holds src pixels, out no more pixels than there are taps for).
#[cfg(target_arch = "x86_64")]
unsafe fn sideways_sse2(xs: &Taps, line: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::*;
    let t = xs.t;
    let zero = _mm_setzero_si128();
    let half = _mm_set1_epi32(128);
    let opaque = _mm_cvtsi32_si128(0xFF00_0000u32 as i32);
    for x in 0..out.len() / 4 {
        let from = line.as_ptr().add(*xs.first.get_unchecked(x) as usize * 4);
        let w = xs.w.as_ptr().add(x * t);
        let mut sum = half;
        let mut k = 0;
        while k < t {
            // B0 G0 R0 A0 B1 G1 R1 A1 -> B0 B1 G0 G1 R0 R1 A0 A1, times w0 w1 w0 w1 ..., added in pairs
            let p = _mm_unpacklo_epi8(_mm_loadl_epi64(from.add(k * 4) as *const __m128i), zero);
            let pairs = _mm_unpacklo_epi16(p, _mm_unpackhi_epi64(p, p));
            let wk = _mm_shuffle_epi32(_mm_cvtsi32_si128((w.add(k) as *const i32).read_unaligned()), 0);
            sum = _mm_add_epi32(sum, _mm_madd_epi16(pairs, wk));
            k += 2;
        }
        let v = _mm_srli_epi32(sum, 8);
        let v = _mm_or_si128(_mm_packus_epi16(_mm_packs_epi32(v, v), zero), opaque);
        (out.as_mut_ptr().add(x * 4) as *mut i32).write_unaligned(_mm_cvtsi128_si32(v));
    }
}

impl Scaler {
    fn new(sw: usize, sh: usize, dw: usize, dh: usize) -> Scaler {
        let (dw, dh) = (dw.min(sw).max(1), dh.min(sh).max(1));
        Scaler { sw, sh, dw, dh, xs: taps(sw, dw), ys: taps(sh, dh), acc: vec![0; sw * 4], line: vec![0; sw * 4] }
    }

    /// `src`: `sh` rows of `sw` BGRA pixels, `pitch` bytes apart. `dst`: dw * dh * 4 bytes.
    ///
    /// Safety: `src` must be readable for (sh - 1) * pitch + sw * 4 bytes.
    unsafe fn run(&mut self, src: *const u8, pitch: usize, dst: &mut [u8]) {
        let (sw, dw) = (self.sw, self.dw);
        if dst.len() < dw * self.dh * 4 {
            return;
        }
        if sw == dw && self.sh == self.dh {
            for y in 0..self.dh {
                let line = std::slice::from_raw_parts(src.add(y * pitch), sw * 4);
                dst[y * dw * 4..(y + 1) * dw * 4].copy_from_slice(line);
            }
            return;
        }
        let ty = self.ys.t;
        for y in 0..self.dh {
            // downwards: the source rows this output row covers become one row
            let first = self.ys.first[y] as usize;
            let row = |k: usize| std::slice::from_raw_parts(src.add((first + k) * pitch), sw * 4);
            let w = &self.ys.w[y * ty..(y + 1) * ty];
            match ty {
                1 => blend([row(0)], [w[0]], &mut self.line),
                2 => blend([row(0), row(1)], [w[0], w[1]], &mut self.line),
                3 => blend([row(0), row(1), row(2)], [w[0], w[1], w[2]], &mut self.line),
                4 => blend([row(0), row(1), row(2), row(3)], [w[0], w[1], w[2], w[3]], &mut self.line),
                _ => {
                    self.acc.iter_mut().for_each(|v| *v = 0);
                    for (k, &w) in w.iter().enumerate() {
                        if w != 0 {
                            for (a, &p) in self.acc.iter_mut().zip(row(k)) {
                                *a = a.wrapping_add(p as u16 * w);
                            }
                        }
                    }
                    for (l, &a) in self.line.iter_mut().zip(self.acc.iter()) {
                        *l = (a.wrapping_add(128) >> 8) as u8;
                    }
                }
            }
            sideways(&self.xs, &self.line, &mut dst[y * dw * 4..(y + 1) * dw * 4]);
        }
    }
}

/// Keeps `clean`, the monitor's current picture at output size without the mouse pointer, up to date.
struct Capture {
    m: Mon,
    dw: usize,
    dh: usize,
    dup: Option<Dup>,
    gdi: Option<GdiSource>,
    /// when to try (again) for the fast way, and how often that has failed in a row
    try_dup: Instant,
    open_fails: u32,
    scaler: Option<Scaler>,
    clean: Vec<u8>,
    have: bool,
    /// why the fast way is not in use, said once in the log
    said: String,
    t_read: Duration,
    t_shrink: Duration,
}

impl Capture {
    fn new(m: &Mon, dw: usize, dh: usize) -> Capture {
        Capture { m: m.clone(), dw, dh, dup: None, gdi: None, try_dup: Instant::now(), open_fails: 0, scaler: None, clean: vec![0; dw * dh * 4], have: false, said: String::new(), t_read: Duration::ZERO, t_shrink: Duration::ZERO }
    }

    fn fast(&self) -> bool {
        self.dup.is_some()
    }

    unsafe fn shrink(&mut self, p: *const u8, pitch: usize, sw: usize, sh: usize) {
        if self.scaler.as_ref().map(|s| s.sw != sw || s.sh != sh).unwrap_or(true) {
            self.scaler = Some(Scaler::new(sw, sh, self.dw, self.dh));
        }
        let t = Instant::now();
        if let Some(s) = self.scaler.as_mut() {
            s.run(p, pitch, &mut self.clean);
        }
        self.t_shrink = t.elapsed();
        self.have = true;
    }

    /// Ok(true): the picture changed. Ok(false): it did not (waited up to `wait` for a change, when
    /// Windows can tell us). Err: there is no picture to be had right now (locked, no monitor).
    fn update(&mut self, wait: Duration) -> Result<bool, ()> {
        // what this round costs; a picture where only the pointer moved needs no reading or shrinking
        (self.t_read, self.t_shrink) = (Duration::ZERO, Duration::ZERO);
        if self.dup.is_none() && Instant::now() >= self.try_dup {
            match Dup::open(&self.m) {
                Ok(d) => {
                    self.dup = Some(d);
                    self.gdi = None;
                    self.have = false; // read it afresh
                    self.open_fails = 0;
                }
                Err(e) => {
                    // Right after the view changed, the capture before this one may still hold the
                    // monitor (Windows allows one reader per program): look again soon a few times,
                    // then only now and then. The slow way fills in meanwhile.
                    self.open_fails += 1;
                    let quick = self.open_fails <= 12;
                    self.try_dup = Instant::now() + if quick { Duration::from_millis(150) } else { Duration::from_secs(5) };
                    if !quick && e != self.said {
                        eprintln!("screen: using the slower way to read the screen ({e})");
                        self.said = e;
                    }
                }
            }
        }
        if let Some(mut d) = self.dup.take() {
            let (sw, sh, always) = (d.w, d.h, !self.have);
            let r = d.next(wait.as_millis() as u32, always, &mut |p, pitch| unsafe { self.shrink(p, pitch, sw, sh) });
            match r {
                Ok(changed) => {
                    if changed {
                        self.t_read = d.took;
                    }
                    self.dup = Some(d);
                    if self.have {
                        return Ok(changed);
                    }
                    // nothing from the fast way yet (it only speaks up when the screen changes):
                    // take this one picture the slow way, so a still screen shows at once
                }
                Err(e) => {
                    // normal when the screen mode changes or a protected screen comes up: try again shortly
                    self.try_dup = Instant::now() + Duration::from_secs(1);
                    let why = format!("fast reading stopped: {} ({:#x})", e.message(), e.code().0);
                    if why != self.said {
                        eprintln!("screen: {why}");
                        self.said = why;
                    }
                }
            }
        }
        if self.gdi.is_none() {
            self.gdi = GdiSource::new(&self.m);
        }
        let t = Instant::now();
        let ok = self.gdi.as_mut().map(|g| g.grab()).unwrap_or(false);
        if !ok {
            self.gdi = None;
            return Err(());
        }
        self.t_read = t.elapsed();
        let (p, w, h) = self.gdi.as_ref().map(|g| (g.full.bits as *const u8, g.full.w as usize, g.full.h as usize)).unwrap();
        unsafe { self.shrink(p, w * 4, w, h) };
        if self.dup.is_some() {
            self.gdi = None; // that was the one-off; the fast way carries on from here
        }
        Ok(true)
    }
}

fn encode(bgra: &[u8], w: i32, h: i32, quality: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(96 * 1024);
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100) as u8);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    enc.encode(bgra, w as u16, h as u16, jpeg_encoder::ColorType::Bgra).ok()?;
    Some(out)
}

/// What making pictures costs on this PC, written to the log now and then while someone is watching.
#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    told: bool,
    n: u32,
    read: Duration,
    shrink: Duration,
    pack: Duration,
    bytes: usize,
}

impl Stats {
    fn add(&mut self, cap: &Capture, pack: Duration, bytes: usize) {
        self.n += 1;
        self.read += cap.t_read;
        self.shrink += cap.t_shrink;
        self.pack += pack;
        self.bytes += bytes;
    }

    fn report(&mut self, idx: usize, cap: &Capture) {
        let since = *self.since.get_or_insert_with(Instant::now);
        // a first line soon after someone starts watching, then one every half minute
        if since.elapsed() < Duration::from_secs(if self.told { 30 } else { 2 }) {
            return;
        }
        if self.n > 0 {
            let ms = |d: Duration| d.as_secs_f64() * 1000.0 / self.n as f64;
            eprintln!(
                "screen {idx}: {}x{} -> {}x{}, {}: {} pictures in {} s; each: read {:.1} ms, shrink {:.1} ms, pack {:.1} ms, {} KB",
                cap.m.w, cap.m.h, cap.dw, cap.dh,
                if cap.fast() { "fast reading" } else { "slow reading" },
                self.n, since.elapsed().as_secs(), ms(self.read), ms(self.shrink), ms(self.pack), self.bytes / self.n as usize / 1024
            );
        }
        *self = Stats { since: Some(Instant::now()), told: true, ..Default::default() };
    }
}

/// `fleet-agent bench`: times each step of making a picture of the first monitor on this PC.
pub fn bench() {
    let mut mons = displays();
    mons.sort_by_key(|m| (m.x, m.y));
    let Some(m) = mons.first().cloned() else { return println!("No screen.") };
    println!("Monitor: {}x{} at {},{} ({} monitor(s) in all)", m.w, m.h, m.x, m.y, mons.len());
    let ms = |d: Duration, n: u32| d.as_secs_f64() * 1000.0 / n.max(1) as f64;
    let jiggle = |i: i32| unsafe {
        // something must change on screen for Windows to hand over a new picture
        let _ = SetCursorPos(m.x + 200 + (i % 2) * 3, m.y + 200);
    };

    // reading: fast way
    let mut full = vec![0u8; m.w as usize * m.h as usize * 4];
    match Dup::open(&m) {
        Err(e) => println!("Fast reading (Desktop Duplication): not available here: {e}"),
        Ok(mut d) => {
            let (mut n, mut total, mut fails) = (0u32, Duration::ZERO, String::new());
            let (w, h) = (d.w, d.h);
            for i in 0..30 {
                jiggle(i);
                let r = d.next(200, true, &mut |p, pitch| unsafe {
                    for y in 0..h.min(m.h as usize) {
                        let line = std::slice::from_raw_parts(p.add(y * pitch), w.min(m.w as usize) * 4);
                        full[y * m.w as usize * 4..y * m.w as usize * 4 + line.len()].copy_from_slice(line);
                    }
                });
                match r {
                    Ok(true) => {
                        n += 1;
                        total += d.took;
                    }
                    Ok(false) => {}
                    Err(e) => fails = format!("{} ({:#x})", e.message(), e.code().0),
                }
            }
            println!("Fast reading (Desktop Duplication): {w}x{h}, {n} of 30 pictures, {:.1} ms each{}", ms(total, n), if fails.is_empty() { String::new() } else { format!(", error: {fails}") });
            let lit = full.chunks_exact(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30).count();
            println!("  its picture: {} % of the pixels are not black", lit * 100 / (full.len() / 4).max(1));
        }
    }

    // reading: slow way, and how far the two agree
    match GdiSource::new(&m) {
        None => println!("Slow reading (GDI): not available"),
        Some(mut g) => {
            let (mut n, mut total) = (0u32, Duration::ZERO);
            for _ in 0..10 {
                let t = Instant::now();
                if g.grab() {
                    n += 1;
                    total += t.elapsed();
                }
            }
            println!("Slow reading (GDI): {n} of 10 pictures, {:.1} ms each", ms(total, n));
            let gp = g.full.pixels();
            if full.iter().any(|&b| b != 0) && gp.len() == full.len() {
                let same = gp.chunks_exact(4).zip(full.chunks_exact(4)).filter(|(a, b)| (a[0] as i32 - b[0] as i32).abs() + (a[1] as i32 - b[1] as i32).abs() + (a[2] as i32 - b[2] as i32).abs() < 24).count();
                println!("  the two ways agree on {} % of the pixels", same * 100 / (gp.len() / 4).max(1));
            } else {
                full.copy_from_slice(gp);
            }
            // the way 1.1.0 shrank pictures: Windows' own smooth scaling during the copy
            let (w, h) = (1280.min(m.w as i32), (m.h as i64 * 1280.min(m.w as i64) / m.w as i64) as i32);
            if let Some(c) = Canvas::new(w, h) {
                unsafe {
                    SetStretchBltMode(c.mem, HALFTONE);
                    let _ = SetBrushOrgEx(c.mem, 0, 0, None);
                    let t = Instant::now();
                    for _ in 0..5 {
                        let _ = StretchBlt(c.mem, 0, 0, w, h, Some(g.screen), m.x, m.y, m.w as i32, m.h as i32, SRCCOPY | CAPTUREBLT);
                        let _ = GdiFlush();
                    }
                    println!("  1.1.0's way (GDI read + smooth shrink to {w}x{h} in one go): {:.1} ms each", ms(t.elapsed(), 5));
                }
            }
        }
    }

    // shrinking and packing
    let mut sizes = vec![m.w, 1920, 1280, 960];
    sizes.retain(|&w| w <= m.w);
    sizes.dedup();
    for out_w in sizes {
        let (dw, dh) = (out_w as usize, (m.h as u64 * out_w as u64 / m.w as u64) as usize);
        let mut s = Scaler::new(m.w as usize, m.h as usize, dw, dh);
        let mut small = vec![0u8; dw * dh * 4];
        let t = Instant::now();
        for _ in 0..10 {
            unsafe { s.run(full.as_ptr(), m.w as usize * 4, &mut small) };
        }
        let shrink = t.elapsed();
        let t = Instant::now();
        let mut bytes = 0;
        for _ in 0..10 {
            bytes = encode(&small, dw as i32, dh as i32, 55).map(|j| j.len()).unwrap_or(0);
        }
        println!("To {dw}x{dh}: shrink {:.1} ms, pack {:.1} ms, {} KB", ms(shrink, 10), ms(t.elapsed(), 10), bytes / 1024);
        if let Some(f) = std::env::var_os("FLEET_BENCH_SAVE").filter(|_| out_w == 1280.min(m.w)) {
            if let Some(j) = encode(&small, dw as i32, dh as i32, 80) {
                let _ = std::fs::write(f, j);
            }
        }
    }
}

impl Run {
    /// Every picture is taken afresh, so the capture never ends on its own.
    pub fn is_dead(&self) -> bool {
        false
    }

    async fn stop_loops(&self) {
        for s in self.loops.lock().await.drain(..) {
            s.store(true, Ordering::Relaxed);
        }
    }

    fn spawn_loop(&self, idx: usize, out_w: u32, fps: u32, quality: u32) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        let (m, tx, last, stopped) = (self.mons[idx].clone(), self.frames.clone(), self.last.clone(), stop.clone());
        std::thread::spawn(move || {
            let gap = Duration::from_millis(1000 / fps.max(1) as u64);
            let w = out_w.min(m.w).max(16) as i32;
            let h = ((m.h as u64 * w as u64) / m.w.max(1) as u64).max(16) as i32;
            let mut canvas: Option<Canvas> = None;
            let mut cap = Capture::new(&m, w as usize, h as usize);
            let mut before: Vec<u8> = Vec::new();
            let mut sent = Instant::now() - Duration::from_secs(60);
            let mut fails = 0u32;
            let mut stats = Stats::default();
            while !stopped.load(Ordering::Relaxed) {
                let t0 = Instant::now();
                if canvas.is_none() {
                    canvas = Canvas::new(w, h);
                }
                // with the fast way this waits until the screen changes (at most one picture's
                // time, and never long, so that "stop" is noticed)
                let got = cap.update(gap.min(Duration::from_millis(100)));
                match (got, canvas.as_mut()) {
                    (Ok(_), Some(c)) if cap.have => {
                        fails = 0;
                        c.pixels_mut().copy_from_slice(&cap.clean);
                        c.draw_pointer(&m);
                        let px = c.pixels();
                        // an unchanged screen is sent again only once a second
                        if px != before.as_slice() || sent.elapsed() >= Duration::from_secs(1) {
                            let t = Instant::now();
                            if let Some(jpeg) = encode(px, w, h, quality) {
                                stats.add(&cap, t.elapsed(), jpeg.len());
                                before.clear();
                                before.extend_from_slice(px);
                                sent = Instant::now();
                                let fr = Arc::new(Frame { mon: idx as u8, w: w as u16, h: h as u16, jpeg });
                                if let Some(slot) = last.lock().unwrap().get_mut(idx) {
                                    *slot = Some(fr.clone());
                                }
                                let _ = tx.send(fr);
                            }
                        }
                    }
                    (Ok(_), _) => {}
                    (Err(()), _) => {
                        // locked, or the display changed: do not spin
                        fails += 1;
                        if fails > 5 {
                            std::thread::sleep(Duration::from_millis(700));
                        }
                    }
                }
                stats.report(idx, &cap);
                while let Some(rest) = gap.checked_sub(t0.elapsed()) {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(rest.min(Duration::from_millis(50)));
                }
            }
        });
        stop
    }

    /// `None` shows every monitor small (an overview); `Some(i)` shows monitor i at full quality.
    pub async fn set_view(&self, view: Option<usize>, params: Option<(u32, u32, u32)>) -> Result<(), String> {
        if let Some(v) = view {
            if v >= self.mons.len() {
                return Err("No such screen".into());
            }
        }
        let mut loops = self.loops.lock().await;
        for s in loops.drain(..) {
            s.store(true, Ordering::Relaxed);
        }
        self.last.lock().unwrap().iter_mut().for_each(|s| *s = None);
        if let Some(p) = params {
            *self.params.lock().unwrap() = (p.0.clamp(320, 3840), p.1.clamp(1, 30), p.2.clamp(20, 95));
        }
        let (maxw, fps, q) = *self.params.lock().unwrap();
        match view {
            Some(i) => {
                self.cur.store(i, Ordering::Relaxed);
                loops.push(self.spawn_loop(i, maxw, fps, q));
            }
            None => {
                for i in 0..self.mons.len() {
                    loops.push(self.spawn_loop(i, 480, 2, 50));
                }
            }
        }
        *self.view.lock().unwrap() = view;
        Ok(())
    }

    pub fn latest(&self) -> Vec<Arc<Frame>> {
        let want = self.view();
        self.last.lock().unwrap().iter().flatten().filter(|f| want.map(|v| v == f.mon as usize).unwrap_or(true)).cloned().collect()
    }

    pub fn view(&self) -> Option<usize> {
        *self.view.lock().unwrap()
    }

    pub fn cur(&self) -> usize {
        self.cur.load(Ordering::Relaxed).min(self.mons.len() - 1)
    }

    pub fn size(&self) -> (u32, u32) {
        let m = &self.mons[self.cur()];
        (m.w, m.h)
    }

    pub async fn pointer_to(&self, nx: f64, ny: f64) {
        let m = &self.mons[self.cur()];
        let px = m.x as f64 + nx.clamp(0.0, 1.0) * (m.w.max(1) - 1) as f64;
        let py = m.y as f64 + ny.clamp(0.0, 1.0) * (m.h.max(1) - 1) as f64;
        // SendInput wants the position as 0..65535 across the whole desktop (all monitors together)
        let (vx, vy, vw, vh) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        let ax = ((px - vx as f64) * 65535.0 / (vw.max(2) - 1) as f64).round() as i32;
        let ay = ((py - vy as f64) * 65535.0 / (vh.max(2) - 1) as f64).round() as i32;
        mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
    }

    /// `code` uses Linux button numbers: 272 left, 273 right, 274 middle. Windows works out double clicks itself.
    pub async fn button(&self, code: i32, down: bool) {
        let flag = match (code, down) {
            (273, true) => MOUSEEVENTF_RIGHTDOWN,
            (273, false) => MOUSEEVENTF_RIGHTUP,
            (274, true) => MOUSEEVENTF_MIDDLEDOWN,
            (274, false) => MOUSEEVENTF_MIDDLEUP,
            (_, true) => MOUSEEVENTF_LEFTDOWN,
            (_, false) => MOUSEEVENTF_LEFTUP,
        };
        mouse(0, 0, 0, flag);
    }

    /// Same units as the Linux agent: about 15 for one step of a mouse wheel, positive is down / right.
    pub async fn scroll(&self, dx: f64, dy: f64) {
        let (wx, wy) = {
            let mut i = self.input.lock().unwrap();
            i.wheel.0 += dx * 8.0; // Windows: 120 for one step
            i.wheel.1 -= dy * 8.0; // and positive is up
            let whole = (i.wheel.0.trunc(), i.wheel.1.trunc());
            i.wheel.0 -= whole.0;
            i.wheel.1 -= whole.1;
            (whole.0 as i32, whole.1 as i32)
        };
        if wy != 0 {
            mouse(0, 0, wy, MOUSEEVENTF_WHEEL);
        }
        if wx != 0 {
            mouse(0, 0, wx, MOUSEEVENTF_HWHEEL);
        }
    }

    /// `sym` is an X11 keysym, the same as the Linux agent receives.
    pub async fn key(&self, sym: i32, down: bool) {
        let sym = sym as u32;
        if let Some((vk, ext, bit)) = modifier(sym) {
            let mut i = self.input.lock().unwrap();
            if down { i.mods |= bit } else { i.mods &= !bit }
            return key_vk(vk, ext, down);
        }
        if let Some((vk, ext)) = special(sym) {
            return key_vk(vk, ext, down);
        }
        let Some(mut ch) = keysym_char(sym) else { return };
        // With Ctrl, Alt, the Windows key or Shift held, press the real key: shortcuts (Ctrl+C...)
        // work, and Shift gives the capital letter or the upper sign as on a real keyboard.
        let mods = self.input.lock().unwrap().mods;
        if mods != 0 {
            let mut u = [0u16; 2];
            if ch.encode_utf16(&mut u).len() == 1 {
                // low byte: the key; high byte: what this character needs held (1 Shift, 2 Ctrl, 4 Alt)
                let r = unsafe { VkKeyScanW(u[0]) };
                let (vk, needs) = ((r & 0xff) as u16, ((r >> 8) & 0xff) as u8);
                if r != -1 && (needs & !1 == 0 || mods & !SHIFT != 0) {
                    // a character that itself needs Shift (Ctrl+Shift+A sent as Ctrl + "A")
                    let add_shift = needs & 1 != 0 && mods & SHIFT == 0;
                    if add_shift && down {
                        key_vk(0xA0, false, true);
                    }
                    key_vk(vk, false, down);
                    if add_shift && !down {
                        key_vk(0xA0, false, false);
                    }
                    return;
                }
            }
            // Shift with a character this keyboard has no key for: its capital, if it has one
            if mods == SHIFT {
                let mut up = ch.to_uppercase();
                if let (Some(c), None) = (up.next(), up.next()) {
                    ch = c;
                }
            }
        }
        // Plain typing: send the character itself, so any keyboard layout gives the right letter.
        if down {
            let mut u = [0u16; 2];
            for unit in ch.encode_utf16(&mut u).iter() {
                key_unicode(*unit, true);
                key_unicode(*unit, false);
            }
        }
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
    let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    unsafe {
        SendInput(&[i], std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_vk(vk: u16, extended: bool, down: bool) {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    let i = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    unsafe {
        SendInput(&[i], std::mem::size_of::<INPUT>() as i32);
    }
}

fn key_unicode(unit: u16, down: bool) {
    let flags = if down { KEYEVENTF_UNICODE } else { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP };
    let i = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    unsafe {
        SendInput(&[i], std::mem::size_of::<INPUT>() as i32);
    }
}

fn keysym_char(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0000..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        _ => None,
    }
}

const SHIFT: u8 = 8;

/// keysym -> (Windows key, "extended" key, which held-modifier bit it sets).
fn modifier(sym: u32) -> Option<(u16, bool, u8)> {
    Some(match sym {
        0xffe1 => (0xA0, false, SHIFT),      // Shift
        0xffe2 => (0xA1, false, SHIFT),
        0xffe3 => (0xA2, false, 1),          // Control
        0xffe4 => (0xA3, true, 1),
        0xffe9 | 0xff7e => (0xA4, false, 2), // Alt
        0xffea => (0xA5, true, 2),
        0xffeb | 0xffe7 => (0x5B, true, 4),  // Super / Meta = the Windows key
        0xffec | 0xffe8 => (0x5C, true, 4),
        _ => return None,
    })
}

/// keysym -> (Windows key, "extended" key)
fn special(sym: u32) -> Option<(u16, bool)> {
    Some(match sym {
        0xff0d => (0x0D, false), // Return
        0xff8d => (0x0D, true),  // keypad Enter
        0xff09 => (0x09, false), // Tab
        0x20 => (0x20, false),   // space
        0xff08 => (0x08, false), // BackSpace
        0xff1b => (0x1B, false), // Escape
        0xffff => (0x2E, true),  // Delete
        0xff63 => (0x2D, true),  // Insert
        0xff51 => (0x25, true),  // arrows: left, up, right, down
        0xff52 => (0x26, true),
        0xff53 => (0x27, true),
        0xff54 => (0x28, true),
        0xff50 => (0x24, true),  // Home
        0xff57 => (0x23, true),  // End
        0xff55 => (0x21, true),  // Page Up
        0xff56 => (0x22, true),  // Page Down
        0xffe5 => (0x14, false), // Caps Lock
        0xff61 => (0x2C, true),  // Print Screen
        0xff13 => (0x13, false), // Pause
        0xff67 => (0x5D, true),  // Menu
        0xffbe..=0xffc9 => ((0x70 + (sym - 0xffbe)) as u16, false), // F1..F12
        _ => return None,
    })
}
