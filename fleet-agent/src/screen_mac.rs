//! macOS version of screen.rs: screen sharing and remote input.
//!
//! Pictures come from Apple's own `screencapture` tool (JPEG), scaled with `sips` when a smaller
//! picture is wanted. Input is posted with CoreGraphics events. macOS asks for two permissions the
//! first time (System Settings > Privacy & Security): Screen Recording (for the picture) and
//! Accessibility (for mouse and keyboard). Both are for this program, `fleet-agent`.
//! Same public interface as the Linux version, so server.rs does not change.
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    sync::{broadcast, Mutex},
    task::JoinHandle,
};

pub struct Frame {
    pub mon: u8,
    pub w: u16,
    pub h: u16,
    pub jpeg: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Mon {
    /// `screencapture -D` number (1 = main display)
    pub node: u32,
    pub x: i32,
    pub y: i32,
    /// size in pixels (what the picture has)
    pub w: u32,
    pub h: u32,
    /// size in points (what mouse events use)
    pw: f64,
    ph: f64,
}

// ---------------------------------------------------------------- CoreGraphics
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

type Ev = *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(d: u32) -> CGRect;
    fn CGDisplayPixelsWide(d: u32) -> usize;
    fn CGDisplayPixelsHigh(d: u32) -> usize;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGEventCreateMouseEvent(src: *const c_void, kind: u32, at: CGPoint, button: u32) -> Ev;
    fn CGEventCreateKeyboardEvent(src: *const c_void, key: u16, down: bool) -> Ev;
    fn CGEventCreateScrollWheelEvent2(src: *const c_void, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ev;
    fn CGEventKeyboardSetUnicodeString(e: Ev, len: std::ffi::c_ulong, s: *const u16);
    fn CGEventSetFlags(e: Ev, flags: u64);
    fn CGEventSetIntegerValueField(e: Ev, field: u32, v: i64);
    fn CGEventPost(tap: u32, e: Ev);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(p: *const c_void);
    fn CFDictionaryCreate(alloc: *const c_void, keys: *const *const c_void, values: *const *const c_void, n: isize, kcb: *const c_void, vcb: *const c_void) -> *const c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: *const c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(opts: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

const HID_TAP: u32 = 0;
const MOUSE_MOVED: u32 = 5;
const SCROLL_PIXEL: u32 = 0;
const FIELD_CLICK_STATE: u32 = 1;
const F_SHIFT: u64 = 0x20000;
const F_CTRL: u64 = 0x40000;
const F_ALT: u64 = 0x80000;
const F_CMD: u64 = 0x100000;

/// Asks macOS whether we may post input; shows the Accessibility prompt the first time.
fn accessibility_ok(prompt: bool) -> bool {
    unsafe {
        if !prompt {
            return AXIsProcessTrustedWithOptions(std::ptr::null());
        }
        let keys = [kAXTrustedCheckOptionPrompt];
        let vals = [kCFBooleanTrue];
        let d = CFDictionaryCreate(std::ptr::null(), keys.as_ptr(), vals.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void, &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void);
        let ok = AXIsProcessTrustedWithOptions(d);
        if !d.is_null() {
            CFRelease(d);
        }
        ok
    }
}

fn post(e: Ev) {
    if !e.is_null() {
        unsafe {
            CGEventPost(HID_TAP, e);
            CFRelease(e as *const c_void);
        }
    }
}

fn displays() -> Vec<Mon> {
    let mut ids = [0u32; 16];
    let mut n = 0u32;
    if unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut n) } != 0 {
        return vec![];
    }
    ids[..n as usize]
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let b = unsafe { CGDisplayBounds(d) };
            let (pw, ph) = unsafe { (CGDisplayPixelsWide(d) as u32, CGDisplayPixelsHigh(d) as u32) };
            Mon { node: i as u32 + 1, x: b.origin.x as i32, y: b.origin.y as i32, w: pw.max(1), h: ph.max(1), pw: b.size.width.max(1.0), ph: b.size.height.max(1.0) }
        })
        .collect()
}

// ---------------------------------------------------------------- session
pub struct Run {
    pub mons: Vec<Mon>,
    cur: AtomicUsize,
    pub frames: broadcast::Sender<Arc<Frame>>,
    last: Arc<std::sync::Mutex<Vec<Option<Arc<Frame>>>>>,
    loops: Mutex<Vec<JoinHandle<()>>>,
    params: std::sync::Mutex<(u32, u32, u32)>,
    view: std::sync::Mutex<Option<usize>>,
    input: std::sync::Mutex<Input>,
    warned_input: AtomicBool,
}

#[derive(Default)]
struct Input {
    pos: CGPoint,
    buttons: u8, // bit 0 left, 1 right, 2 middle
    flags: u64,
    last_click: Option<(u32, Instant, CGPoint)>,
    clicks: i64,
}

static RUN: Mutex<Option<(Arc<Run>, usize)>> = Mutex::const_new(None);

/// Nothing to forget on macOS: the permission lives in System Settings.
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

/// macOS only applies a new Screen Recording permission to a program after it restarts. So once the
/// permission is missing, watch macOS's permission list; when fleet-agent is allowed there, exit and
/// let launchd (KeepAlive) start us again with the permission in effect.
fn watch_for_permission() {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async {
        let me = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default().replace('\'', "");
        let q = format!("select auth_value from access where service='kTCCServiceScreenCapture' and client='{me}'");
        for _ in 0..600 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let granted = Command::new("/usr/bin/sqlite3")
                .arg("/Library/Application Support/com.apple.TCC/TCC.db")
                .arg(&q)
                .output()
                .await
                .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "2")
                .unwrap_or(false);
            if granted {
                eprintln!("fleet-agent: Screen Recording allowed, restarting to use it");
                std::process::exit(0);
            }
        }
        WATCHING.store(false, Ordering::SeqCst);
    });
}

async fn start(maxw: u32, fps: u32, quality: u32) -> Result<Run, String> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        unsafe { CGRequestScreenCaptureAccess() };
        let _ = accessibility_ok(true); // ask for both at once, so one visit to the Mac is enough
        watch_for_permission();
        return Err("The Mac needs permission first: on the Mac, open System Settings > Privacy & Security > Screen Recording and turn on fleet-agent \
                    (and Accessibility, for mouse and keyboard). Then try again."
            .into());
    }
    let _ = accessibility_ok(true);
    let mut mons = displays();
    if mons.is_empty() {
        return Err("This Mac has no screen to share. Plug in a monitor (or an HDMI dummy plug) and try again.".into());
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
        warned_input: AtomicBool::new(false),
    };
    let mut probe = run.frames.subscribe();
    run.set_view(if n > 1 { None } else { Some(0) }, None).await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match probe.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return Ok(()),
                Err(_) => return Err(()),
            }
        }
    })
    .await
    .map_err(|_| "The Mac did not produce a picture. Check that fleet-agent is allowed under Screen Recording in System Settings.".to_string())?
    .map_err(|_| "The screen capture stopped".to_string())?;
    Ok(run)
}

fn jpeg_size(b: &[u8]) -> Option<(u16, u16)> {
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let m = b[i + 1];
        if (0xC0..=0xC3).contains(&m) {
            return Some((u16::from_be_bytes([b[i + 7], b[i + 8]]), u16::from_be_bytes([b[i + 5], b[i + 6]])));
        }
        i += 2 + u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
    }
    None
}

/// One picture of display `node`, at most `out_w` pixels wide.
async fn grab(node: u32, src_w: u32, out_w: u32, quality: u32, dir: &std::path::Path) -> Option<Vec<u8>> {
    let raw = dir.join(format!("d{node}.jpg"));
    let ok = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-C", "-D", &node.to_string(), "-t", "jpg"])
        .arg(&raw)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return None;
    }
    if out_w + 8 < src_w {
        let small = dir.join(format!("d{node}s.jpg"));
        let ok = Command::new("/usr/bin/sips")
            .args(["--resampleWidth", &out_w.to_string(), "-s", "format", "jpeg", "-s", "formatOptions", &quality.to_string()])
            .arg(&raw)
            .arg("--out")
            .arg(&small)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return tokio::fs::read(&small).await.ok();
        }
    }
    tokio::fs::read(&raw).await.ok()
}

impl Run {
    /// The Linux capture can end on its own; here every picture is taken afresh, so it never does.
    pub fn is_dead(&self) -> bool {
        false
    }

    async fn stop_loops(&self) {
        for h in self.loops.lock().await.drain(..) {
            h.abort();
        }
    }

    fn spawn_loop(&self, idx: usize, out_w: u32, fps: u32, quality: u32) -> JoinHandle<()> {
        let m = self.mons[idx].clone();
        let tx = self.frames.clone();
        let last = self.last.clone();
        let out_w = out_w.min(m.w).max(160);
        tokio::spawn(async move {
            let dir = std::env::temp_dir().join(format!("fleet-agent-{}", std::process::id()));
            let _ = tokio::fs::create_dir_all(&dir).await;
            let gap = Duration::from_millis(1000 / fps.max(1) as u64);
            let mut fails = 0;
            loop {
                let t0 = Instant::now();
                match grab(m.node, m.w, out_w, quality, &dir).await {
                    Some(jpeg) if jpeg.len() > 4 && jpeg[0] == 0xFF && jpeg[1] == 0xD8 => {
                        fails = 0;
                        let (w, h) = jpeg_size(&jpeg).unwrap_or((0, 0));
                        let fr = Arc::new(Frame { mon: idx as u8, w, h, jpeg });
                        if let Some(slot) = last.lock().unwrap().get_mut(idx) {
                            *slot = Some(fr.clone());
                        }
                        let _ = tx.send(fr);
                    }
                    _ => {
                        fails += 1;
                        if fails > 20 {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                }
                if let Some(rest) = gap.checked_sub(t0.elapsed()) {
                    tokio::time::sleep(rest).await;
                }
            }
        })
    }

    /// `None` shows every monitor small (an overview); `Some(i)` shows monitor i at full quality.
    pub async fn set_view(&self, view: Option<usize>, params: Option<(u32, u32, u32)>) -> Result<(), String> {
        if let Some(v) = view {
            if v >= self.mons.len() {
                return Err("No such screen".into());
            }
        }
        let mut loops = self.loops.lock().await;
        for h in loops.drain(..) {
            h.abort();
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

    fn can_input(&self) -> bool {
        let ok = accessibility_ok(false);
        if !ok && !self.warned_input.swap(true, Ordering::Relaxed) {
            accessibility_ok(true);
            eprintln!("fleet-agent: mouse and keyboard need Accessibility permission (System Settings > Privacy & Security > Accessibility)");
        }
        ok
    }

    pub async fn pointer_to(&self, nx: f64, ny: f64) {
        if !self.can_input() {
            return;
        }
        let m = &self.mons[self.cur()];
        let p = CGPoint { x: m.x as f64 + nx.clamp(0.0, 1.0) * m.pw, y: m.y as f64 + ny.clamp(0.0, 1.0) * m.ph };
        let mut i = self.input.lock().unwrap();
        i.pos = p;
        // while a button is held, macOS wants "dragged" events instead of "moved"
        let (kind, btn) = if i.buttons & 1 != 0 { (6, 0) } else if i.buttons & 2 != 0 { (7, 1) } else if i.buttons & 4 != 0 { (27, 2) } else { (MOUSE_MOVED, 0) };
        let e = unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, p, btn) };
        if !e.is_null() {
            unsafe { CGEventSetFlags(e, i.flags) };
        }
        post(e);
    }

    /// `code` uses Linux button numbers: 272 left, 273 right, 274 middle.
    pub async fn button(&self, code: i32, down: bool) {
        if !self.can_input() {
            return;
        }
        let (bit, btn, dn, up) = match code {
            273 => (2u8, 1u32, 3u32, 4u32),
            274 => (4, 2, 25, 26),
            _ => (1, 0, 1, 2),
        };
        let mut i = self.input.lock().unwrap();
        if down {
            i.buttons |= bit;
            // double / triple clicks: macOS counts them from the click-state field
            let now = Instant::now();
            let near = |a: CGPoint, b: CGPoint| (a.x - b.x).abs() < 6.0 && (a.y - b.y).abs() < 6.0;
            i.clicks = match i.last_click {
                Some((b, t, p)) if b == btn && now.duration_since(t) < Duration::from_millis(450) && near(p, i.pos) => i.clicks + 1,
                _ => 1,
            };
            i.last_click = Some((btn, now, i.pos));
        } else {
            i.buttons &= !bit;
        }
        let e = unsafe { CGEventCreateMouseEvent(std::ptr::null(), if down { dn } else { up }, i.pos, btn) };
        if !e.is_null() {
            unsafe {
                CGEventSetIntegerValueField(e, FIELD_CLICK_STATE, i.clicks.max(1));
                CGEventSetFlags(e, i.flags);
            }
        }
        post(e);
    }

    pub async fn scroll(&self, dx: f64, dy: f64) {
        if !self.can_input() {
            return;
        }
        // Linux: positive dy scrolls down. macOS: positive wheel1 scrolls up.
        let e = unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), SCROLL_PIXEL, 2, (-dy).round() as i32, (-dx).round() as i32, 0) };
        post(e);
    }

    /// `sym` is an X11 keysym, the same as the Linux agent receives.
    pub async fn key(&self, sym: i32, down: bool) {
        if !self.can_input() {
            return;
        }
        let sym = sym as u32;
        let mut i = self.input.lock().unwrap();
        if let Some((code, flag)) = modifier(sym) {
            if down { i.flags |= flag } else { i.flags &= !flag }
            let e = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) };
            if !e.is_null() {
                unsafe { CGEventSetFlags(e, i.flags) };
            }
            return post(e);
        }
        if let Some(code) = special(sym) {
            let e = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) };
            if !e.is_null() {
                unsafe { CGEventSetFlags(e, i.flags) };
            }
            return post(e);
        }
        let Some(ch) = keysym_char(sym) else { return };
        // With Command / Control / Option held, send the real key so shortcuts (Cmd+C...) work.
        if i.flags & (F_CMD | F_CTRL | F_ALT) != 0 {
            if let Some(code) = ansi(ch.to_ascii_lowercase()) {
                let e = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) };
                if !e.is_null() {
                    unsafe { CGEventSetFlags(e, i.flags) };
                }
                return post(e);
            }
        }
        // Plain typing: send the character itself, so any keyboard layout gives the right letter.
        if !down {
            return;
        }
        let mut buf = [0u16; 2];
        let s = ch.encode_utf16(&mut buf);
        for d in [true, false] {
            let e = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), 0, d) };
            if !e.is_null() {
                unsafe {
                    CGEventSetFlags(e, i.flags & !F_SHIFT);
                    CGEventKeyboardSetUnicodeString(e, s.len() as std::ffi::c_ulong, s.as_ptr());
                }
            }
            post(e);
        }
    }
}

fn keysym_char(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0000..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        _ => None,
    }
}

fn modifier(sym: u32) -> Option<(u16, u64)> {
    Some(match sym {
        0xffe1 => (56, F_SHIFT),
        0xffe2 => (60, F_SHIFT),
        0xffe3 => (59, F_CTRL),
        0xffe4 => (62, F_CTRL),
        0xffe9 | 0xff7e => (58, F_ALT),
        0xffea | 0xfe03 => (61, F_ALT),
        0xffeb | 0xffe7 => (55, F_CMD), // Super / Meta = Command
        0xffec | 0xffe8 => (54, F_CMD),
        _ => return None,
    })
}

fn special(sym: u32) -> Option<u16> {
    Some(match sym {
        0xff0d | 0xff8d => 36, // Return / keypad Enter
        0xff09 => 48,          // Tab
        0x20 => 49,            // space
        0xff08 => 51,          // BackSpace
        0xff1b => 53,          // Escape
        0xffff => 117,         // Delete (forward)
        0xff51 => 123,
        0xff53 => 124,
        0xff54 => 125,
        0xff52 => 126,
        0xff50 => 115, // Home
        0xff57 => 119, // End
        0xff55 => 116, // Page Up
        0xff56 => 121, // Page Down
        0xffe5 => 57,  // Caps Lock
        0xffbe => 122,
        0xffbf => 120,
        0xffc0 => 99,
        0xffc1 => 118,
        0xffc2 => 96,
        0xffc3 => 97,
        0xffc4 => 98,
        0xffc5 => 100,
        0xffc6 => 101,
        0xffc7 => 109,
        0xffc8 => 103,
        0xffc9 => 111,
        _ => return None,
    })
}

/// US (ANSI) key codes, for shortcuts.
fn ansi(c: char) -> Option<u16> {
    Some(match c {
        'a' => 0, 's' => 1, 'd' => 2, 'f' => 3, 'h' => 4, 'g' => 5, 'z' => 6, 'x' => 7, 'c' => 8, 'v' => 9,
        'b' => 11, 'q' => 12, 'w' => 13, 'e' => 14, 'r' => 15, 'y' => 16, 't' => 17, '1' => 18, '2' => 19,
        '3' => 20, '4' => 21, '6' => 22, '5' => 23, '=' => 24, '9' => 25, '7' => 26, '-' => 27, '8' => 28,
        '0' => 29, ']' => 30, 'o' => 31, 'u' => 32, '[' => 33, 'i' => 34, 'p' => 35, 'l' => 37, 'j' => 38,
        '\'' => 39, 'k' => 40, ';' => 41, '\\' => 42, ',' => 43, '/' => 44, 'n' => 45, 'm' => 46, '.' => 47,
        '`' => 50,
        _ => return None,
    })
}
