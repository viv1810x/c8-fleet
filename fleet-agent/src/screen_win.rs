//! Screen sharing and remote input on Windows.
//! Pictures: the screen is copied with GDI (scaled by Windows itself) and packed as JPEG here.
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
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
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
    /// Ctrl, Alt or Windows key held: bit 0 Ctrl, 1 Alt, 2 Windows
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

/// Everything GDI needs to copy one monitor into memory at a given size; freed when dropped.
struct Grabber {
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
    m: Mon,
    w: i32,
    h: i32,
}

impl Grabber {
    fn new(m: &Mon, out_w: u32) -> Option<Grabber> {
        let w = out_w.min(m.w).max(16) as i32;
        let h = ((m.h as u64 * w as u64) / m.w.max(1) as u64).max(16) as i32;
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let mem = CreateCompatibleDC(Some(screen));
            if mem.is_invalid() {
                ReleaseDC(None, screen);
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
                    ReleaseDC(None, screen);
                    return None;
                }
            };
            let old = SelectObject(mem, HGDIOBJ(bmp.0));
            SetStretchBltMode(mem, HALFTONE); // smooth scaling
            let _ = SetBrushOrgEx(mem, 0, 0, None);
            Some(Grabber { screen, mem, bmp, old, bits: bits as *const u8, m: m.clone(), w, h })
        }
    }

    /// Copies the monitor (and the mouse pointer) into the buffer. False when Windows refuses,
    /// which is what happens while the PC is locked.
    fn grab(&mut self) -> bool {
        unsafe {
            let m = &self.m;
            let ok = if self.w == m.w as i32 && self.h == m.h as i32 {
                BitBlt(self.mem, 0, 0, self.w, self.h, Some(self.screen), m.x, m.y, SRCCOPY | CAPTUREBLT).is_ok()
            } else {
                StretchBlt(self.mem, 0, 0, self.w, self.h, Some(self.screen), m.x, m.y, m.w as i32, m.h as i32, SRCCOPY | CAPTUREBLT).as_bool()
            };
            if !ok {
                return false;
            }
            // the copy has no mouse pointer in it: draw the current one where it is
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
            true
        }
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4) }
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.mem);
            ReleaseDC(None, self.screen);
        }
    }
}

fn encode(bgra: &[u8], w: i32, h: i32, quality: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(96 * 1024);
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100) as u8);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    enc.encode(bgra, w as u16, h as u16, jpeg_encoder::ColorType::Bgra).ok()?;
    Some(out)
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
            let mut grabber: Option<Grabber> = None;
            let mut before: Vec<u8> = Vec::new();
            let mut sent = Instant::now() - Duration::from_secs(60);
            let mut fails = 0u32;
            while !stopped.load(Ordering::Relaxed) {
                let t0 = Instant::now();
                if grabber.is_none() {
                    grabber = Grabber::new(&m, out_w);
                }
                let ok = grabber.as_mut().map(|g| g.grab()).unwrap_or(false);
                if let (true, Some(g)) = (ok, grabber.as_ref()) {
                    {
                        let px = g.pixels();
                        // an unchanged screen is sent again only once a second
                        if px != before.as_slice() || sent.elapsed() >= Duration::from_secs(1) {
                            if let Some(jpeg) = encode(px, g.w, g.h, quality) {
                                before.clear();
                                before.extend_from_slice(px);
                                sent = Instant::now();
                                let fr = Arc::new(Frame { mon: idx as u8, w: g.w as u16, h: g.h as u16, jpeg });
                                if let Some(slot) = last.lock().unwrap().get_mut(idx) {
                                    *slot = Some(fr.clone());
                                }
                                let _ = tx.send(fr);
                            }
                        }
                    }
                }
                if ok {
                    fails = 0;
                } else {
                    // locked, or the display changed: start over with fresh handles, and do not spin
                    fails += 1;
                    grabber = None;
                    if fails > 5 {
                        std::thread::sleep(Duration::from_millis(700));
                    }
                }
                if let Some(rest) = gap.checked_sub(t0.elapsed()) {
                    std::thread::sleep(rest);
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
        let Some(ch) = keysym_char(sym) else { return };
        // With Ctrl, Alt or the Windows key held, press the real key so shortcuts (Ctrl+C...) work.
        if self.input.lock().unwrap().mods != 0 {
            let mut u = [0u16; 2];
            if ch.encode_utf16(&mut u).len() == 1 {
                let r = unsafe { VkKeyScanW(u[0]) };
                if r != -1 {
                    return key_vk((r & 0xff) as u16, false, down);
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

/// keysym -> (Windows key, "extended" key, which held-modifier bit it sets). Shift is a real key
/// press too, but it does not turn typing into a shortcut, so it sets no bit.
fn modifier(sym: u32) -> Option<(u16, bool, u8)> {
    Some(match sym {
        0xffe1 => (0xA0, false, 0),          // Shift
        0xffe2 => (0xA1, false, 0),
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
