//! A pretend screen, for testing the agent without a desktop (`--features fake-screen`; never part
//! of a release). Pictures are GStreamer's moving test pattern, so every one differs; mouse and
//! keyboard events are not applied anywhere but written, one per line, to the file named by
//! FLEET_FAKE_LOG. Everything above this module (pacing, input order, key taps) runs for real.
use std::{
    io::Write,
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::Instant,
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
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

pub struct Run {
    pub mons: Vec<Mon>,
    pub frames: broadcast::Sender<Arc<Frame>>,
    last: Arc<StdMutex<Option<Arc<Frame>>>>,
    pipe: Mutex<Option<(Child, JoinHandle<()>)>>,
    params: StdMutex<(u32, u32, u32)>,
    began: Instant,
}

static RUN: Mutex<Option<(Arc<Run>, usize)>> = Mutex::const_new(None);

pub fn forget() {}

pub async fn acquire(maxw: u32, fps: u32, quality: u32) -> Result<Arc<Run>, String> {
    let mut g = RUN.lock().await;
    if let Some((r, n)) = g.as_mut() {
        *n += 1;
        return Ok(r.clone());
    }
    let (tx, _) = broadcast::channel(8);
    let run = Arc::new(Run {
        mons: vec![Mon { x: 0, y: 0, w: 1920, h: 1080 }],
        frames: tx,
        last: Default::default(),
        pipe: Mutex::new(None),
        params: StdMutex::new((maxw.clamp(320, 3840), fps.clamp(1, 60), quality.clamp(20, 95))),
        began: Instant::now(),
    });
    let mut first = run.frames.subscribe();
    run.set_view(Some(0), None).await?;
    if tokio::time::timeout(std::time::Duration::from_secs(10), first.recv()).await.is_err() {
        return Err("The test pattern did not start (is GStreamer installed?)".into());
    }
    *g = Some((run.clone(), 1));
    Ok(run)
}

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
            r.stop().await;
        }
    }
}

fn find_eoi(b: &[u8]) -> Option<usize> {
    b.windows(2).position(|w| w == [0xFF, 0xD9]).map(|i| i + 2)
}

impl Run {
    pub fn is_dead(&self) -> bool {
        false
    }

    async fn stop(&self) {
        if let Some((mut child, reader)) = self.pipe.lock().await.take() {
            reader.abort();
            let _ = child.start_kill();
        }
    }

    pub async fn set_view(&self, _view: Option<usize>, params: Option<(u32, u32, u32)>) -> Result<(), String> {
        self.stop().await;
        if let Some(p) = params {
            *self.params.lock().unwrap() = (p.0.clamp(320, 3840), p.1.clamp(1, 60), p.2.clamp(20, 95));
        }
        let (maxw, fps, q) = *self.params.lock().unwrap();
        let w = maxw.min(1920) & !1;
        let h = (w * 9 / 16) & !1;
        let mut child = Command::new("gst-launch-1.0")
            .args(["-q", "videotestsrc", "is-live=true", "pattern=ball", "!"])
            .arg(format!("video/x-raw,width={w},height={h},framerate={fps}/1"))
            .args(["!", "jpegenc", &format!("quality={q}"), "!", "fdsink", "fd=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("gst-launch-1.0: {e}"))?;
        let mut out = child.stdout.take().ok_or("no output from the test pattern")?;
        let (tx, last) = (self.frames.clone(), self.last.clone());
        let reader = tokio::spawn(async move {
            let mut acc: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut buf = vec![0u8; 256 * 1024];
            while let Ok(n) = out.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..n]);
                while let Some(end) = find_eoi(&acc) {
                    let jpeg: Vec<u8> = acc.drain(..end).collect();
                    let fr = Arc::new(Frame { mon: 0, w: w as u16, h: h as u16, jpeg });
                    *last.lock().unwrap() = Some(fr.clone());
                    let _ = tx.send(fr);
                }
            }
        });
        *self.pipe.lock().await = Some((child, reader));
        Ok(())
    }

    pub fn latest(&self) -> Vec<Arc<Frame>> {
        self.last.lock().unwrap().iter().cloned().collect()
    }

    pub fn view(&self) -> Option<usize> {
        Some(0)
    }

    pub fn size(&self) -> (u32, u32) {
        (1920, 1080)
    }

    fn note(&self, what: String) {
        if let Some(path) = std::env::var_os("FLEET_FAKE_LOG") {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                // one write per line, so lines stay whole even if two events were ever applied at once
                let _ = f.write_all(format!("{} {what}\n", self.began.elapsed().as_millis()).as_bytes());
            }
        }
    }

    pub async fn pointer_to(&self, nx: f64, ny: f64) {
        self.note(format!("move {nx:.3} {ny:.3}"));
    }
    pub async fn button(&self, code: i32, down: bool) {
        self.note(format!("btn {code} {}", if down { "down" } else { "up" }));
    }
    pub async fn scroll(&self, dx: f64, dy: f64) {
        self.note(format!("scroll {dx:.1} {dy:.1}"));
    }
    pub async fn key(&self, sym: i32, down: bool) {
        // FLEET_FAKE_SLOW=ms: a machine that takes its time over every key (a busy desktop)
        if let Some(ms) = std::env::var("FLEET_FAKE_SLOW").ok().and_then(|v| v.parse::<u64>().ok()) {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
        self.note(format!("key {sym:#x} {}", if down { "down" } else { "up" }));
    }
}
