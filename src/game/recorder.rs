//! Windows may stop drawing a minimized window entirely. This worker owns the
//! capture process, its clock and its stop conditions, even between UI frames.
use super::*;
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};

const POLL: Duration = Duration::from_millis(400);

#[derive(Clone, PartialEq)]
pub(super) struct Options {
    enabled: bool,
    allowed: bool,
    studio_busy: bool,
    ff: Option<PathBuf>,
    dir: PathBuf,
    watch: Arc<[String]>,
    pub(super) capture_audio: bool,
    pub(super) height: u32,
    pub(super) fps: u32,
    pub(super) encoder: String,
    max_bytes: u64,
    max_time: Duration,
    notifications: bool,
}

impl Options {
    fn watches(&self, window: &win::GameWindow) -> bool {
        self.watch.iter().any(|exe| exe.eq_ignore_ascii_case(&window.exe))
    }

    fn paused(&self) -> Option<&'static str> {
        if !self.enabled {
            Some("Auto capture is off")
        } else if !self.allowed {
            Some("Waiting for EmberStream to finish starting")
        } else if self.studio_busy {
            Some("Paused while Studio is streaming or recording")
        } else if self.ff.is_none() {
            Some("Install FFmpeg to enable game capture")
        } else {
            None
        }
    }
}

enum Command {
    Configure(Arc<Options>),
    Stop(Instant),
    Quit,
}

#[derive(Clone)]
pub(super) struct Live {
    pub window: win::GameWindow,
    pub partial: PathBuf,
    pub started: Instant,
    pub stopping: bool,
    pub audio_status: Arc<Mutex<String>>,
}

// Only the latest snapshot is needed, even if the window is hidden for hours.
// Neither FFmpeg nor filesystem work runs under this lock.
#[derive(Default)]
struct Snapshot {
    live: Option<Live>,
    status: String,
    notice: Option<Result<String, String>>,
    changed: bool,
}

pub(super) struct Recorder {
    tx: Sender<Command>,
    worker: Option<JoinHandle<()>>,
    previous: Option<Arc<Options>>,
    shared: Arc<Mutex<Snapshot>>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::with_foreground(win::foreground_game_window)
    }

    fn with_foreground(foreground: impl Fn() -> Option<win::GameWindow> + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::<Mutex<Snapshot>>::default();
        let view = shared.clone();
        let worker = thread::spawn(move || run(rx, view, foreground));
        Self { tx, worker: Some(worker), previous: None, shared }
    }

    pub fn configure(&mut self, c: &Config, ff: Option<&Path>, studio_busy: bool, allowed: bool) {
        let g = &c.games;
        let options = Options {
            enabled: g.enabled,
            allowed,
            studio_busy,
            ff: ff.map(Path::to_owned),
            dir: g.folder(&c.record_dir),
            watch: self.previous.as_ref().filter(|old| old.watch.as_ref() == g.games.as_slice())
                .map(|old| old.watch.clone()).unwrap_or_else(|| Arc::from(g.games.as_slice())),
            capture_audio: g.capture_audio,
            height: g.height,
            fps: g.fps,
            encoder: c.encoder.clone(),
            max_bytes: g.max_gib.clamp(1, 500) as u64 * GIB,
            max_time: Duration::from_secs(g.max_minutes.clamp(1, 240) as u64 * 60),
            notifications: c.notifications,
        };
        if self.previous.as_deref() != Some(&options) {
            let options = Arc::new(options);
            self.previous = Some(options.clone());
            let _ = self.tx.send(Command::Configure(options));
        }
    }

    pub fn poll(&self, status: &mut String, live: &mut Option<Live>) -> (bool, Option<Result<String, String>>) {
        let mut view = self.shared.lock().unwrap();
        if !view.changed { return (false, None); }
        view.changed = false;
        *live = view.live.clone();
        status.clone_from(&view.status);
        (true, view.notice.take())
    }

    pub fn stop(&self, started: Instant) {
        let _ = self.tx.send(Command::Stop(started));
    }

    pub fn finish(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.tx.send(Command::Quit);
            let _ = worker.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) { self.finish(); }
}

#[derive(Default)]
struct Session {
    capture: Option<Capture>,
    skipped: Option<win::GameWindow>,
    status: String,
    last_storage_check: Option<Instant>,
}

fn run(rx: Receiver<Command>, shared: Arc<Mutex<Snapshot>>, foreground: impl Fn() -> Option<win::GameWindow>) {
    let mut options: Option<Arc<Options>> = None;
    let mut session = Session::default();
    loop {
        let next_command = if session.capture.is_none() && options.as_ref().is_none_or(|o| o.paused().is_some()) {
            // Nothing needs a clock until the user arms capture.
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else if session.capture.as_ref().is_some_and(|c| c.stopping.is_some()) {
            rx.recv_timeout(Duration::from_millis(50))
        } else {
            rx.recv_timeout(POLL)
        };
        match next_command {
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Command::Configure(next)) => {
                if options.as_ref().is_none_or(|old| old.enabled != next.enabled) {
                    session.skipped = None;
                }
                options = Some(next);
            }
            Ok(Command::Stop(started)) => {
                if let Some(c) = session.capture.as_mut().filter(|c| c.started == started) {
                    session.skipped = Some(c.window.clone());
                    c.request_stop();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(o) = options.as_ref() else { continue };
        let mut notice = session.tick(o, &foreground);
        if let Some(message) = notice.as_ref() {
            if o.notifications && !win::app_in_foreground() {
                match message {
                    Ok(text) => crate::tray::notify("Game capture", text),
                    Err(text) => crate::tray::notify("Game capture failed", text),
                }
                // Don't replay old tray notifications when the window is restored.
                notice = None;
            }
        }
        let mut view = shared.lock().unwrap();
        let identity = |c: &Live| (c.started, c.stopping);
        let current = session.capture.as_ref().map(|c| (c.started, c.stopping.is_some()));
        if view.live.as_ref().map(identity) != current || view.status != session.status || notice.is_some() {
            view.live = session.capture.as_ref().map(|c| Live {
                window: c.window.clone(),
                partial: c.partial.clone(),
                started: c.started,
                stopping: c.stopping.is_some(),
                audio_status: c.audio_status.clone(),
            });
            view.status.clone_from(&session.status);
            if notice.is_some() || current.is_some() { view.notice = notice; }
            view.changed = true;
        }
    }
    if let Some(mut c) = session.capture {
        c.request_stop();
        while c.poll().is_none() { thread::sleep(Duration::from_millis(50)); }
    }
}

impl Session {
    fn tick(&mut self, o: &Options, foreground: &impl Fn() -> Option<win::GameWindow>) -> Option<Result<String, String>> {
        if self.skipped.as_ref().is_some_and(|s| !win::game_window_alive(s)) {
            self.skipped = None;
        }
        if let Some(c) = self.capture.as_mut() {
            let elapsed = c.started.elapsed();
            if c.stopping.is_none() {
                let due = self.last_storage_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
                let full = due && directory_bytes(c.partial.parent().unwrap_or(&o.dir)) >= o.max_bytes;
                if due { self.last_storage_check = Some(Instant::now()); }
                let no_frames = elapsed > Duration::from_secs(25) && c.frames.load(Ordering::Relaxed) == 0;
                if full || no_frames || elapsed >= o.max_time {
                    self.skipped = Some(c.window.clone());
                    c.request_stop();
                } else if o.paused().is_some() || !o.watches(&c.window) || !win::game_window_alive(&c.window) {
                    c.request_stop();
                }
            }
            if let Some(result) = c.poll() {
                if result.is_err() { self.skipped = Some(c.window.clone()); }
                self.capture = None;
                self.status = o.paused().unwrap_or("Waiting for a recognized game").into();
                return Some(result.map(|p| format!("Game video saved: {}", p.file_name().unwrap_or_default().to_string_lossy())));
            }
            return None;
        }

        if let Some(reason) = o.paused() {
            self.status = reason.into();
            return None;
        }
        let Some(window) = foreground().filter(|w| o.watches(w)) else {
            self.status = "Armed — waiting for a recognized game".into();
            return None;
        };
        if self.skipped.as_ref().is_some_and(|s| s.hwnd == window.hwnd && s.pid == window.pid) {
            self.status = "Session stopped. Close the game or toggle Auto record to rearm.".into();
            return None;
        }
        if directory_bytes(&o.dir) >= o.max_bytes {
            self.status = "Storage limit reached. Free space or raise the limit.".into();
            return None;
        }
        self.last_storage_check = Some(Instant::now());
        match Capture::start(o.ff.as_deref()?, o, window.clone(), &o.dir) {
            Ok(capture) => {
                self.capture = Some(capture);
                self.status = format!("Recording {}", window.title);
                Some(Ok(self.status.clone()))
            }
            Err(e) => {
                self.skipped = Some(window);
                self.status = e.clone();
                Some(Err(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armed_worker_detects_games_between_ui_frames_and_respects_studio() {
        let (tx, rx) = mpsc::channel();
        let mut recorder = Recorder::with_foreground(move || {
            let _ = tx.send(());
            None
        });
        let mut config = Config::default();
        config.games.enabled = true;
        let ff = Some(Path::new("ffmpeg.exe"));
        recorder.configure(&config, ff, true, true);
        assert!(rx.recv_timeout(POLL + Duration::from_millis(50)).is_err());
        recorder.configure(&config, ff, false, true);
        // No calls to poll(), update() or configure() between these checks.
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        recorder.finish();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Err(RecvTimeoutError::Disconnected)));
    }
}
