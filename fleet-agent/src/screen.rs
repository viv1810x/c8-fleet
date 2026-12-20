//! Screen sharing and remote input through the desktop's own RemoteDesktop + ScreenCast portals.
//! The first time, the machine shows a "Share your screen" prompt; its answer is remembered
//! (restore token) so later sessions start without asking.
//!
//! Every monitor that was shared is available. The picture is either an overview (all monitors, small)
//! or one monitor at full quality. Frames come from PipeWire through a short GStreamer pipeline
//! (pipewiresrc -> jpegenc) and are cut out of its output at JPEG start/end markers. Each monitor is
//! scaled with its exact width and height so the picture keeps the monitor's real shape.
use ashpd::desktop::{
    remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    PersistMode, Session,
};
use std::{
    os::fd::{AsRawFd, OwnedFd},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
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
    pub node: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

pub struct Run {
    rd: RemoteDesktop,
    session: Session<RemoteDesktop>,
    pub mons: Vec<Mon>,
    cur: AtomicUsize,
    fd: OwnedFd,
    pub frames: broadcast::Sender<Arc<Frame>>,
    last: Arc<std::sync::Mutex<Vec<Option<Arc<Frame>>>>>,
    pipes: Mutex<Vec<Pipe>>,
    /// set when a picture pipeline ended by itself: sharing was stopped on the machine, or GStreamer died
    dead: Arc<AtomicBool>,
    params: std::sync::Mutex<(u32, u32, u32)>,
    view: std::sync::Mutex<Option<usize>>,
}

/// One running picture pipeline. `stopping` is set before we end it ourselves, so its reader does not report a failure.
struct Pipe {
    child: Child,
    reader: JoinHandle<()>,
    stopping: Arc<AtomicBool>,
}

static RUN: Mutex<Option<(Arc<Run>, usize)>> = Mutex::const_new(None);

fn token_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("fleet-agent").join("screen-token")
}

/// Forgets which screens were allowed, so the machine asks again (and lets you pick several monitors).
pub fn forget() {
    let _ = std::fs::remove_file(token_path());
}

/// Starts screen sharing, or joins the one already running.
pub async fn acquire(maxw: u32, fps: u32, quality: u32) -> Result<Arc<Run>, String> {
    let mut g = RUN.lock().await;
    if let Some((r, n)) = g.as_mut() {
        if !r.is_dead() {
            *n += 1;
            return Ok(r.clone());
        }
    }
    // the previous capture ended on the machine: clear it away and ask again
    if let Some((old, _)) = g.take() {
        old.stop_pipes().await;
        let _ = old.session.close().await;
    }
    let run = Arc::new(start(maxw.clamp(320, 3840), fps.clamp(1, 60), quality.clamp(20, 95)).await?);
    *g = Some((run.clone(), 1));
    Ok(run)
}

/// Gives back a capture got from `acquire`. A capture that was already replaced (it had died) counts for nothing.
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
            r.stop_pipes().await;
            let _ = r.session.close().await;
        }
    }
}

fn es(e: ashpd::Error) -> String {
    let s = e.to_string();
    if s.to_lowercase().contains("cancel") || s.contains("denied") {
        "Screen sharing was declined on the machine. Allow it when the prompt appears there.".to_string()
    } else {
        format!("Screen sharing is not available here: {s}")
    }
}

fn save_token(t: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let p = token_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::remove_file(&p); // so an older, more widely readable file is not reused
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p) {
        let _ = f.write_all(t.as_bytes());
    }
}

/// Asks the desktop for the screens and for mouse and keyboard control. Returns the shared monitors and the PipeWire door.
async fn negotiate(rd: &RemoteDesktop, sc: &Screencast, session: &Session<RemoteDesktop>) -> Result<(Vec<Mon>, OwnedFd), String> {
    let token = std::fs::read_to_string(token_path()).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    rd.select_devices(
        session,
        SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token.as_deref()),
    )
    .await
    .map_err(es)?;
    sc.select_sources(
        session,
        SelectSourcesOptions::default().set_cursor_mode(CursorMode::EMBEDDED).set_sources(SourceType::MONITOR).set_multiple(true),
    )
    .await
    .map_err(es)?;
    let started = tokio::time::timeout(Duration::from_secs(120), rd.start(session, None, Default::default()))
        .await
        .map_err(|_| "Nobody answered the screen sharing prompt on the machine".to_string())?
        .map_err(es)?
        .response()
        .map_err(es)?;
    if let Some(t) = started.restore_token() {
        save_token(t);
    }
    let mut mons: Vec<Mon> = started
        .streams()
        .iter()
        .map(|s| {
            let (w, h) = s.size().map(|(w, h)| (w.max(1) as u32, h.max(1) as u32)).unwrap_or((1920, 1080));
            let (x, y) = s.position().unwrap_or((0, 0));
            Mon { node: s.pipe_wire_node_id(), x, y, w, h }
        })
        .collect();
    if mons.is_empty() {
        return Err("The machine did not share a screen".into());
    }
    mons.sort_by_key(|m| (m.x, m.y)); // numbered left to right
    let fd = sc.open_pipe_wire_remote(session, Default::default()).await.map_err(es)?;
    Ok((mons, fd))
}

async fn start(maxw: u32, fps: u32, quality: u32) -> Result<Run, String> {
    let rd = RemoteDesktop::new().await.map_err(es)?;
    let sc = Screencast::new().await.map_err(es)?;
    let session = rd.create_session(Default::default()).await.map_err(es)?;
    let (mons, fd) = match negotiate(&rd, &sc, &session).await {
        Ok(x) => x,
        Err(e) => {
            let _ = session.close().await; // do not leave a half-made sharing session behind
            return Err(e);
        }
    };
    let n_mons = mons.len();
    let (tx, _) = broadcast::channel(8);
    let run = Run { rd, session, mons, cur: AtomicUsize::new(0), fd, frames: tx, last: Arc::new(std::sync::Mutex::new(vec![None; n_mons])), pipes: Mutex::new(Vec::new()), dead: Arc::new(AtomicBool::new(false)), params: std::sync::Mutex::new((maxw, fps, quality)), view: std::sync::Mutex::new(None) };
    // wait for the first picture so the caller knows it works
    let mut probe = run.frames.subscribe();
    let first = if run.mons.len() > 1 { None } else { Some(0) };
    let ready = async {
        run.set_view(first, None).await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match probe.recv().await {
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return Ok(()),
                    Err(_) => return Err(()),
                }
            }
        })
        .await
        .map_err(|_| "The screen did not produce a picture (is GStreamer's PipeWire plugin installed?)".to_string())?
        .map_err(|_| "The screen capture stopped".to_string())
    };
    if let Err(e) = ready.await {
        run.stop_pipes().await;
        let _ = run.session.close().await;
        return Err(e);
    }
    Ok(run)
}

fn find_eoi(b: &[u8]) -> Option<usize> {
    b.windows(2).position(|w| w == [0xFF, 0xD9]).map(|i| i + 2)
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

impl Run {
    async fn stop_pipes(&self) {
        for mut p in self.pipes.lock().await.drain(..) {
            p.stopping.store(true, Ordering::SeqCst);
            p.reader.abort();
            let _ = p.child.start_kill();
        }
    }

    /// True once the capture ended by itself; it has to be started again.
    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    fn spawn_pipe(&self, idx: usize, out_w: u32, fps: u32, quality: u32) -> Result<Pipe, String> {
        let m = &self.mons[idx];
        let out_w = out_w.min(m.w).max(160) & !1;
        let out_h = (((out_w as f64) * (m.h as f64) / (m.w as f64)).round() as u32).max(2) & !1;
        let raw = self.fd.as_raw_fd();
        let mut cmd = Command::new("gst-launch-1.0");
        cmd.args(["-q", "pipewiresrc", "fd=3", &format!("path={}", m.node), "do-timestamp=true", "!", "videoconvert", "!", "videorate", "drop-only=true", &format!("max-rate={fps}"), "!", "videoscale", "!"])
            .arg(format!("video/x-raw,width={out_w},height={out_h},pixel-aspect-ratio=1/1"))
            .args(["!", "jpegenc", &format!("quality={quality}"), "!", "fdsink", "fd=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        unsafe {
            cmd.pre_exec(move || {
                if raw == 3 {
                    let fl = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, fl & !libc::FD_CLOEXEC);
                } else if libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(|e| format!("Needs GStreamer with the PipeWire and JPEG plugins on that machine ({e})"))?;
        let mut out = child.stdout.take().ok_or("no output from the capture pipeline")?;
        let tx = self.frames.clone();
        let last = self.last.clone();
        let stopping = Arc::new(AtomicBool::new(false));
        let (stop2, dead) = (stopping.clone(), self.dead.clone());
        let reader = tokio::spawn(async move {
            let mut acc: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = match out.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                acc.extend_from_slice(&buf[..n]);
                while let Some(end) = find_eoi(&acc) {
                    let jpeg: Vec<u8> = acc.drain(..end).collect();
                    if jpeg.len() > 4 && jpeg[0] == 0xFF && jpeg[1] == 0xD8 {
                        let (w, h) = jpeg_size(&jpeg).unwrap_or((0, 0));
                        let fr = Arc::new(Frame { mon: idx as u8, w, h, jpeg });
                        if let Some(slot) = last.lock().unwrap().get_mut(idx) {
                            *slot = Some(fr.clone());
                        }
                        let _ = tx.send(fr);
                    }
                }
                if acc.len() > 16 << 20 {
                    acc.clear();
                }
            }
            if !stop2.load(Ordering::SeqCst) {
                dead.store(true, Ordering::SeqCst); // it ended without us stopping it
            }
        });
        Ok(Pipe { child, reader, stopping })
    }

    /// `None` shows every monitor small (an overview); `Some(i)` shows monitor i at full quality.
    pub async fn set_view(&self, view: Option<usize>, params: Option<(u32, u32, u32)>) -> Result<(), String> {
        if let Some(v) = view {
            if v >= self.mons.len() {
                return Err("No such screen".into());
            }
        }
        let mut pipes = self.pipes.lock().await;
        for mut p in pipes.drain(..) {
            p.stopping.store(true, Ordering::SeqCst);
            p.reader.abort();
            let _ = p.child.start_kill();
        }
        self.last.lock().unwrap().iter_mut().for_each(|s| *s = None);
        if let Some(p) = params {
            *self.params.lock().unwrap() = (p.0.clamp(320, 3840), p.1.clamp(1, 60), p.2.clamp(20, 95));
        }
        let (maxw, fps, q) = *self.params.lock().unwrap();
        match view {
            Some(i) => {
                self.cur.store(i, Ordering::Relaxed);
                pipes.push(self.spawn_pipe(i, maxw, fps, q)?);
            }
            None => {
                for i in 0..self.mons.len() {
                    pipes.push(self.spawn_pipe(i, 480, 4, 50)?);
                }
            }
        }
        *self.view.lock().unwrap() = view;
        Ok(())
    }

    /// The newest picture of each monitor, for an app that just connected.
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
        let _ = self.rd.notify_pointer_motion_absolute(&self.session, m.node, nx.clamp(0.0, 1.0) * m.w as f64, ny.clamp(0.0, 1.0) * m.h as f64, Default::default()).await;
    }
    pub async fn button(&self, code: i32, down: bool) {
        let _ = self.rd.notify_pointer_button(&self.session, code, if down { KeyState::Pressed } else { KeyState::Released }, Default::default()).await;
    }
    pub async fn scroll(&self, dx: f64, dy: f64) {
        let _ = self.rd.notify_pointer_axis(&self.session, dx, dy, Default::default()).await;
    }
    pub async fn key(&self, sym: i32, down: bool) {
        let _ = self.rd.notify_keyboard_keysym(&self.session, sym, if down { KeyState::Pressed } else { KeyState::Released }, Default::default()).await;
    }
}
