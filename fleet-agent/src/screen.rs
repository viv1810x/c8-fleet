//! Screen sharing and remote input through the desktop's own RemoteDesktop + ScreenCast portals.
//! The first time, the machine shows a "Share your screen" prompt; its answer is remembered
//! (restore token) so later sessions start without asking.
//!
//! Frames come from PipeWire through a short GStreamer pipeline (pipewiresrc -> jpegenc) and are cut
//! out of its output at JPEG start/end markers.
use ashpd::desktop::{
    remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    PersistMode, Session,
};
use std::{os::fd::AsRawFd, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::{watch, Mutex},
    task::JoinHandle,
};

pub struct Frame {
    pub w: u16,
    pub h: u16,
    pub jpeg: Vec<u8>,
}

pub struct Run {
    rd: RemoteDesktop,
    session: Session<RemoteDesktop>,
    node: u32,
    size: (f64, f64),
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
    _child: Child,
    reader: JoinHandle<()>,
}

static RUN: Mutex<Option<(Arc<Run>, usize)>> = Mutex::const_new(None);

fn token_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("fleet-agent").join("screen-token")
}

/// Starts screen sharing, or joins the one already running.
pub async fn acquire(maxw: u32, fps: u32, quality: u32) -> Result<Arc<Run>, String> {
    let mut g = RUN.lock().await;
    if let Some((r, n)) = g.as_mut() {
        *n += 1;
        return Ok(r.clone());
    }
    let run = Arc::new(start(maxw.clamp(320, 3840), fps.clamp(1, 60), quality.clamp(20, 95)).await?);
    *g = Some((run.clone(), 1));
    Ok(run)
}

pub async fn release() {
    let mut g = RUN.lock().await;
    let done = match g.as_mut() {
        Some((_, n)) => {
            *n = n.saturating_sub(1);
            *n == 0
        }
        None => false,
    };
    if done {
        if let Some((r, _)) = g.take() {
            r.reader.abort();
            let _ = r.session.close().await;
        }
    }
}

async fn start(maxw: u32, fps: u32, quality: u32) -> Result<Run, String> {
    let es = |e: ashpd::Error| {
        let s = e.to_string();
        if s.to_lowercase().contains("cancel") || s.contains("denied") {
            "Screen sharing was declined on the machine. Allow it when the prompt appears there.".to_string()
        } else {
            format!("Screen sharing is not available here: {s}")
        }
    };
    let rd = RemoteDesktop::new().await.map_err(es)?;
    let sc = Screencast::new().await.map_err(es)?;
    let session = rd.create_session(Default::default()).await.map_err(es)?;
    let token = std::fs::read_to_string(token_path()).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    rd.select_devices(
        &session,
        SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token.as_deref()),
    )
    .await
    .map_err(es)?;
    sc.select_sources(
        &session,
        SelectSourcesOptions::default().set_cursor_mode(CursorMode::EMBEDDED).set_sources(SourceType::MONITOR).set_multiple(false),
    )
    .await
    .map_err(es)?;
    let started = tokio::time::timeout(Duration::from_secs(120), rd.start(&session, None, Default::default()))
        .await
        .map_err(|_| "Nobody answered the screen sharing prompt on the machine".to_string())?
        .map_err(es)?
        .response()
        .map_err(es)?;
    if let Some(t) = started.restore_token() {
        let p = token_path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, t);
    }
    let stream = started.streams().first().ok_or("The machine did not share a screen")?.clone();
    let node = stream.pipe_wire_node_id();
    let size = stream.size().map(|(w, h)| (w as f64, h as f64)).unwrap_or((1920.0, 1080.0));
    let fd = sc.open_pipe_wire_remote(&session, Default::default()).await.map_err(es)?;

    let out_w = (size.0 as u32).min(maxw).max(160) & !1;
    let raw = fd.as_raw_fd();
    let mut cmd = Command::new("gst-launch-1.0");
    cmd.args(["-q", "pipewiresrc", "fd=3", &format!("path={node}"), "do-timestamp=true", "!", "videoconvert", "!", "videorate", "drop-only=true", &format!("max-rate={fps}"), "!", "videoscale", "!"])
        .arg(format!("video/x-raw,width={out_w}"))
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
    drop(fd);
    let (tx, rx) = watch::channel(None);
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
                    let _ = tx.send(Some(Arc::new(Frame { w, h, jpeg })));
                }
            }
            if acc.len() > 16 << 20 {
                acc.clear();
            }
        }
        let _ = tx.send(None);
    });
    // wait for the first picture so the caller knows it works
    let mut probe = rx.clone();
    tokio::time::timeout(Duration::from_secs(15), probe.wait_for(|f| f.is_some()))
        .await
        .map_err(|_| "The screen did not produce a picture (is GStreamer's PipeWire plugin installed?)".to_string())?
        .map_err(|_| "The screen capture stopped".to_string())?;
    Ok(Run { rd, session, node, size, frames: rx, _child: child, reader })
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
    pub fn size(&self) -> (u32, u32) {
        (self.size.0 as u32, self.size.1 as u32)
    }
    pub async fn pointer_to(&self, nx: f64, ny: f64) {
        let _ = self.rd.notify_pointer_motion_absolute(&self.session, self.node, nx.clamp(0.0, 1.0) * self.size.0, ny.clamp(0.0, 1.0) * self.size.1, Default::default()).await;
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
