//! Independent, opt-in game-window recording and local clip library.
//! Capture the chosen HWND and its process audio; never silently fall back to desktop capture.
use crate::{appaudio, config::Config, ffmpeg, output, project, win};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{atomic::{AtomicBool, AtomicU64, Ordering}, mpsc::{self, Receiver}, Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const MAX_SHARE: u64 = 150 * 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;
const BUILTIN: &[&str] = &[
    "RobloxPlayerBeta.exe", "VRChat.exe", "FortniteClient-Win64-Shipping.exe",
    "Minecraft.Windows.exe", "cs2.exe", "VALORANT-Win64-Shipping.exe", "r5apex.exe",
    "Overwatch.exe", "RocketLeague.exe", "GTA5.exe", "GTA5_Enhanced.exe",
    "League of Legends.exe", "Destiny2.exe", "RainbowSix.exe", "GenshinImpact.exe",
    "HonkaiStarRail.exe", "eldenring.exe", "Palworld-Win64-Shipping.exe", "Terraria.exe",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub folder: String,
    pub games: Vec<String>,
    pub capture_audio: bool,
    pub height: u32,
    pub fps: u32,
    pub max_gib: u32,
    pub max_minutes: u32,
    pub share_base: String,
    /// DPAPI-protected credential, never plaintext in config.json.
    pub share_secret: String,
    pub links: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: false, folder: String::new(), games: BUILTIN.iter().map(|x| (*x).into()).collect(),
            capture_audio: true, height: 720, fps: 30, max_gib: 20, max_minutes: 120,
            share_base: String::new(), share_secret: String::new(), links: BTreeMap::new() }
    }
}

impl Settings {
    pub fn matches(&self, exe: &str) -> bool {
        self.games.iter().any(|s| s.eq_ignore_ascii_case(exe))
    }
    pub fn folder(&self, recording: &str) -> PathBuf {
        if self.folder.trim().is_empty() { Path::new(recording).join("EmberStream Games") }
        else { PathBuf::from(&self.folder) }
    }
    pub fn add_game(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && name.len() <= 200 && !name.contains(['/', '\\', ':']) &&
            name.to_ascii_lowercase().ends_with(".exe") && !self.matches(name) {
            self.games.push(name.to_owned());
        }
    }
}

fn name_for(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(exe);
    let safe: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(52).collect();
    if safe.is_empty() { "Game".into() } else { safe }
}
fn stamp() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let mut nonce = [0u8; 6];
    let _ = getrandom::getrandom(&mut nonce);
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    format!("{t}_{suffix}")
}
fn video_file(p: &Path) -> bool {
    p.extension().and_then(|x| x.to_str()).is_some_and(|x| ["mkv", "mp4", "mov", "webm", "avi", "m4v"].iter().any(|e| x.eq_ignore_ascii_case(e)))
}
pub fn clip_name(path: &Path) -> String {
    let s = path.file_stem().and_then(|x| x.to_str()).unwrap_or("Video");
    // Our names contain a timestamp + unique suffix. Keep original imported names.
    let parts: Vec<_> = s.split("__").collect();
    if parts.len() > 1 && parts[1].split('_').next().is_some_and(|t| t.len() >= 12 && t.chars().all(|c| c.is_ascii_digit())) {
        return parts[0].replace('_', " ");
    }
    s.to_owned()
}
pub fn size_text(bytes: u64) -> String {
    if bytes >= GIB { format!("{:.1} GB", bytes as f64 / GIB as f64) }
    else { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
}
pub fn duration_text(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 { return "—".into(); }
    let s = seconds as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
fn directory_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e|
        e.file_type().ok().filter(|t| t.is_file()).and_then(|_| e.metadata().ok()).map(|m| m.len())
    ).fold(0, u64::saturating_add)
}

struct Capture {
    child: Child,
    window: win::GameWindow,
    partial: PathBuf,
    final_path: PathBuf,
    started: Instant,
    frames: Arc<AtomicU64>,
    audio_stop: Arc<AtomicBool>,
    audio_status: Arc<Mutex<String>>,
    error: Arc<Mutex<String>>,
    stopping: Option<Instant>,
}

impl Capture {
    fn start(ffmpeg_path: &Path, c: &Config, window: win::GameWindow, dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create gaming folder: {e}"))?;
        let base = format!("{}__{}", name_for(&window.exe), stamp());
        let partial = dir.join(format!("{base}.recording.mkv"));
        let final_path = dir.join(format!("{base}.mkv"));
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut quality = c.clone();
        quality.height = if c.games.height == 1080 { 1080 } else { 720 };
        quality.width = quality.height * 16 / 9;
        quality.fps = if c.games.fps == 60 { 60 } else { 30 };
        quality.video_kbps = match (quality.height, quality.fps) {
            (1080, 60) => 8000, (1080, _) => 6000, (_, 60) => 5000, _ => 3500,
        };
        quality.audio_kbps = 160;
        // gfxcapture works with a specific HWND on modern FFmpeg/Windows. No desktop or title fallback.
        let source = format!("gfxcapture=hwnd={}:capture_cursor=1:max_framerate={}:width={}:height={}:resize_mode=scale_aspect,hwdownload,format=bgra",
            window.hwnd as u64, quality.fps, quality.width, quality.height);
        let vf = format!("fps={},scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1",
            quality.fps, quality.width, quality.height, quality.width, quality.height);
        let mut child = ffmpeg::command(ffmpeg_path)
            .args(["-hide_banner","-loglevel","warning","-nostats","-progress","pipe:2","-stats_period","1"])
            .args(["-thread_queue_size","128","-f","lavfi","-i",&source])
            .args(["-thread_queue_size","128","-f","s16le","-ar","48000","-ac","2",
                "-probesize","32","-analyzeduration","0","-i",&format!("tcp://127.0.0.1:{port}")])
            .args(["-map","0:v:0","-map","1:a:0","-vf",&vf,"-shortest"])
            .args(output::encoder_args(&quality))
            .args(["-f","matroska","-n"]).arg(&partial)
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped())
            .spawn().map_err(|e| format!("Could not start game capture: {e}"))?;
        win::adopt(&child);
        let frames = Arc::new(AtomicU64::new(0));
        let error = Arc::new(Mutex::new(String::new()));
        let (f, err) = (frames.clone(), error.clone());
        ffmpeg::follow_log(child.stderr.take().unwrap(), move |line| {
            if let Some(n) = line.strip_prefix("frame=").and_then(|n| n.trim().parse::<u64>().ok()) {
                f.store(n, Ordering::Relaxed);
            } else if !line.contains('=') && !line.trim().is_empty() {
                *err.lock().unwrap() = line;
            }
        });
        let audio_stop = Arc::new(AtomicBool::new(false));
        let audio_status = Arc::new(Mutex::new(if c.games.capture_audio { String::new() } else { "Game audio off".into() }));
        let queue: appaudio::Queue = Default::default();
        if c.games.capture_audio {
            appaudio::capture_session(window.pid, window.exe.clone(), queue.clone(), audio_stop.clone(), audio_status.clone());
        }
        // Independent audio clock: exact game audio only, silence when unavailable.
        let stop = audio_stop.clone();
        std::thread::spawn(move || {
            let begin = Instant::now();
            let mut stream = loop {
                if stop.load(Ordering::Relaxed) || begin.elapsed() > Duration::from_secs(25) { return; }
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                    Err(_) => return,
                }
            };
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            queue.lock().unwrap().clear();
            let mut next = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                let mut data = Vec::with_capacity(1920);
                {
                    let mut q = queue.lock().unwrap();
                    for _ in 0..480 {
                        for v in q.pop_front().unwrap_or([0.0; 2]) {
                            data.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
                        }
                    }
                }
                if stream.write_all(&data).is_err() { break; }
                next += Duration::from_millis(10);
                if let Some(wait) = next.checked_duration_since(Instant::now()) { std::thread::sleep(wait); }
                else if next.elapsed() > Duration::from_millis(100) { next = Instant::now(); }
            }
        });
        Ok(Self { child, window, partial, final_path, started: Instant::now(), frames, audio_stop, audio_status, error, stopping: None })
    }
    fn request_stop(&mut self) {
        if self.stopping.is_none() {
            self.stopping = Some(Instant::now());
            if let Some(mut stdin) = self.child.stdin.take() { let _ = stdin.write_all(b"q\n"); }
        }
    }
    fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        if self.stopping.is_some_and(|t| t.elapsed() > Duration::from_secs(8)) { let _ = self.child.kill(); }
        let status = match self.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(s)) => s,
            Err(e) => return Some(Err(format!("Capture process error: {e}"))),
        };
        self.audio_stop.store(true, Ordering::Relaxed);
        let n = fs::metadata(&self.partial).map(|m| m.len()).unwrap_or(0);
        if status.success() && self.frames.load(Ordering::Relaxed) > 0 && n > 4096 {
            // A Matroska file may still be recoverable if killed. Preserve it, never delete.
            if let Err(e) = fs::rename(&self.partial, &self.final_path) {
                return Some(Err(format!("Recording was saved as {} but could not rename: {e}", self.partial.display())));
            }
            return Some(Ok(self.final_path.clone()));
        }
        Some(Err(format!("Game capture did not finish normally ({status}). {}. A partial file, if present, was kept in the library for recovery.", self.error.lock().unwrap())))
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.audio_stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub bytes: u64,
    pub modified: SystemTime,
    pub gaming: bool,
    pub recovered: bool,
}
impl Item {
    pub fn name(&self) -> String { clip_name(&self.path) }
    pub fn key(&self) -> String { self.path.to_string_lossy().into_owned() }
}
pub fn scan_library(game: &Path, recordings: &Path, excluded: &[PathBuf]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (folder, gaming) in [(game, true), (recordings, false)] {
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = e.path();
            if !video_file(&path) || excluded.iter().any(|p| p == &path) { continue; }
            if !e.file_type().map(|t| t.is_file()).unwrap_or(false) { continue; }
            let Ok(m) = e.metadata() else { continue };
            if m.len() < 1024 { continue; }
            let identity = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(identity) { continue; }
            let recovered = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".recording.mkv"));
            items.push(Item { path, bytes: m.len(), modified: m.modified().unwrap_or(UNIX_EPOCH), gaming, recovered });
        }
    }
    items.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
    items
}

#[derive(Default)]
pub struct Meta {
    pub seconds: Option<f64>,
    pub pixels: Option<Vec<u8>>,
}
pub fn metadata(ff: &Path, item: &Item) -> Meta {
    let file = item.path.to_string_lossy();
    let secs = project::probe(ff, &file).ok().map(|c| c.source_len).filter(|s| s.is_finite() && *s > 0.0);
    let at = secs.map_or(0.0, |s| (s * 0.1).min(4.0));
    let pixels = ffmpeg::command(ff).args(["-hide_banner","-loglevel","error","-nostdin","-ss",&format!("{at:.2}"),"-i"])
        .arg(&item.path).args(["-frames:v","1","-vf","scale=360:202:force_original_aspect_ratio=increase,crop=360:202","-f","rawvideo","-pix_fmt","rgba","pipe:1"])
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok().and_then(|o| (o.stdout.len() == 360*202*4).then_some(o.stdout));
    Meta { seconds: secs, pixels }
}

/// Discord/browser friendly H.264/AAC MP4, moov before mdat. Do not copy unknown codecs.
pub fn make_mp4(ff: &Path, source: &Path, output: &Path, last_seconds: Option<u32>) -> Result<(), String> {
    let mut cmd = ffmpeg::command(ff);
    cmd.args(["-hide_banner","-loglevel","error","-nostdin","-n"]);
    if let Some(n) = last_seconds {
        let file = source.to_string_lossy();
        let duration = project::probe(ff, &file)?.source_len;
        if !duration.is_finite() || duration <= 0.0 { return Err("Could not determine clip duration".into()); }
        cmd.args(["-ss", &format!("{:.3}", (duration - n as f64).max(0.0))]);
    }
    let child = cmd.arg("-i").arg(source)
        .args(["-map","0:v:0","-map","0:a:0?","-vf","scale=w='min(1280,iw)':h=-2:force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1","-c:v","libx264",
            "-preset","veryfast","-crf","24","-pix_fmt","yuv420p","-c:a","aac","-b:a","128k","-movflags","+faststart","-map_metadata","-1","-f","mp4"])
        .arg(output).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    win::adopt(&child);
    let result = child.wait_with_output().map_err(|e| e.to_string())?;
    if result.status.success() && fs::metadata(output).is_ok_and(|m| m.len() > 0) { Ok(()) }
    else {
        let _ = fs::remove_file(output);
        Err(format!("Could not make MP4: {}", String::from_utf8_lossy(&result.stderr).chars().take(350).collect::<String>()))
    }
}

pub fn checked_base(base: &str) -> Result<String, String> {
    let u = url::Url::parse(base.trim()).map_err(|_| "Enter the HTTPS address of your clip server".to_owned())?;
    let local = u.host_str().is_some_and(|h| h == "localhost" || h == "127.0.0.1" || h == "[::1]");
    if u.host_str().is_none() || !(u.scheme() == "https" || (u.scheme() == "http" && local))
        || !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err("Use an HTTPS server URL with no credentials, query or fragment (HTTP is allowed only for local testing).".into());
    }
    Ok(u.as_str().trim_end_matches('/').to_owned())
}
fn good_id(id: &str) -> bool { id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) }
fn share_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().redirects(0).timeout_connect(Duration::from_secs(10)).timeout_write(Duration::from_secs(90)).timeout_read(Duration::from_secs(90)).build()
}
fn require_token(token: &str) -> Result<(), String> {
    if token.trim().is_empty() || token.contains(['\r','\n']) { Err("Enter the upload token in Sharing settings".into()) } else { Ok(()) }
}
pub fn upload(ff: &Path, source: &Path, base: &str, token: &str) -> Result<String, String> {
    let base = checked_base(base)?;
    require_token(token)?;
    let work = crate::config::data_dir().join("share-work");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let temp = work.join(format!("{}.mp4", stamp()));
    let result = (|| {
        // Long sessions can be huge; make a short highlight instead of silently cutting them.
        if project::probe(ff, &source.to_string_lossy())?.source_len > 600.0 {
            return Err("Sharing is limited to videos of 10 minutes or less. Make a 30/60/120-second highlight first.".into());
        }
        make_mp4(ff, source, &temp, None)?;
        let file = fs::File::open(&temp).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        if size > MAX_SHARE { return Err("Video exceeds the 150 MiB upload limit. Make a shorter clip.".into()); }
        let response = share_agent().post(&format!("{base}/api/clips"))
            .set("Authorization", &format!("Bearer {token}")).set("Content-Type", "video/mp4")
            .set("Content-Length", &size.to_string()).send(file).map_err(|e| format!("Upload failed: {e}"))?;
        let body: serde_json::Value = serde_json::from_reader(response.into_reader().take(8192)).map_err(|_| "Invalid clip-server response".to_owned())?;
        let id = body.get("id").and_then(|v| v.as_str()).filter(|id| good_id(id)).ok_or("Invalid clip ID")?;
        Ok(format!("{base}/v/{id}.mp4"))
    })();
    let _ = fs::remove_file(temp);
    result
}
pub fn revoke(base: &str, token: &str, link: &str) -> Result<(), String> {
    require_token(token)?;
    let base = checked_base(base)?;
    let id = link.strip_prefix(&format!("{base}/v/")).and_then(|s| s.strip_suffix(".mp4")).filter(|id| good_id(id))
        .ok_or("This link belongs to another server. Configure its original server first.")?;
    share_agent().delete(&format!("{base}/api/clips/{id}")).set("Authorization", &format!("Bearer {token}"))
        .call().map(|_| ()).map_err(|e| format!("Could not revoke link: {e}"))
}

pub enum JobResult { Clip(Result<PathBuf, String>), Import(Result<PathBuf, String>), Share(String, Result<String, String>), Revoke(String, Result<(), String>) }

pub struct State {
    capture: Option<Capture>,
    scan_at: Instant,
    detection_at: Instant,
    skipped: Option<win::GameWindow>,
    last_enabled: bool,
    pub status: String,
    pub items: Vec<Item>,
    pub usage: u64,
    pub metadata: HashMap<PathBuf, (u64, Option<f64>, Option<eframe::egui::TextureHandle>)>,
    pub meta_job: Option<Receiver<Vec<(PathBuf, u64, Meta)>>>,
    pub job: Option<Receiver<JobResult>>,
    pub job_label: String,
    pub search: String,
    pub filter: usize,
    pub selected: Option<PathBuf>,
    pub games_open: bool,
    pub share_open: bool,
    pub watch_windows: Vec<win::GameWindow>,
    pub watch_input: String,
    pub token: String,
    pub pending_share: Option<PathBuf>,
    pub pending_revoke: Option<String>,
}
impl State {
    pub fn new(settings: &Settings) -> Self {
        use base64::Engine;
        let token = base64::engine::general_purpose::STANDARD.decode(&settings.share_secret).ok()
            .and_then(|b| win::unprotect(&b)).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
        Self { capture: None, scan_at: Instant::now() - Duration::from_secs(60),
            detection_at: Instant::now() - Duration::from_secs(60), skipped: None, last_enabled: false, status: "Auto capture is off".into(),
            items: vec![], usage: 0, metadata: HashMap::new(), meta_job: None, job: None, job_label: String::new(), search: String::new(),
            filter: 0, selected: None, games_open: false, share_open: false, watch_windows: vec![], watch_input: String::new(), token,
            pending_share: None, pending_revoke: None }
    }
    pub fn active(&self) -> bool { self.capture.is_some() }
    pub fn busy(&self) -> bool { self.active() || self.job.is_some() }
    pub fn recording(&self) -> Option<(&win::GameWindow, Duration, bool)> {
        self.capture.as_ref().map(|c| (&c.window, c.started.elapsed(), c.stopping.is_some()))
    }
    pub fn current_audio(&self) -> String {
        self.capture.as_ref().map(|c| c.audio_status.lock().unwrap().clone()).unwrap_or_default()
    }
    pub fn stop(&mut self) {
        if let Some(c) = &mut self.capture { self.skipped = Some(c.window.clone()); c.request_stop(); }
    }
    pub fn refresh(&mut self) { self.scan_at = Instant::now() - Duration::from_secs(60); }
    pub fn finish(&mut self) {
        if let Some(c) = &mut self.capture {
            c.request_stop();
            while c.poll().is_none() { std::thread::sleep(Duration::from_millis(50)); }
        }
        self.capture = None;
    }
    pub fn tick(&mut self, c: &Config, ff: Option<&Path>, studio_busy: bool, allowed: bool) -> Option<Result<String, String>> {
        if self.last_enabled != c.games.enabled { self.last_enabled = c.games.enabled; self.skipped = None; }
        if let Some(s) = &self.skipped {
            if !win::game_window_alive(s) { self.skipped = None; }
        }
        if let Some(capture) = &mut self.capture {
            if !c.games.enabled || !c.games.matches(&capture.window.exe) || studio_busy || !allowed || !win::game_window_alive(&capture.window) || capture.started.elapsed() >= Duration::from_secs(c.games.max_minutes.clamp(1, 240) as u64 * 60) {
                // Never accidentally restart after time cap; otherwise resume naturally after studio stops.
                if capture.started.elapsed() >= Duration::from_secs(c.games.max_minutes.clamp(1,240) as u64 * 60) { self.skipped = Some(capture.window.clone()); }
                capture.request_stop();
            }
            if capture.started.elapsed() > Duration::from_secs(25) && capture.frames.load(Ordering::Relaxed) == 0 {
                self.skipped = Some(capture.window.clone());
                capture.request_stop();
            }
            if let Some(result) = capture.poll() {
                if result.is_err() { self.skipped = Some(capture.window.clone()); }
                self.capture = None; self.refresh();
                return Some(result.map(|p| format!("Game video saved: {}", p.file_name().unwrap_or_default().to_string_lossy())));
            }
        }
        if self.detection_at.elapsed() < Duration::from_millis(900) { return None; }
        self.detection_at = Instant::now();
        let dir = c.games.folder(&c.record_dir);
        if self.active() {
            self.usage = directory_bytes(&dir);
            if self.usage >= c.games.max_gib.clamp(1, 500) as u64 * GIB {
                self.stop(); self.status = "Storage limit reached — saving session".into();
            }
            return None;
        }
        self.status = if !c.games.enabled { "Auto capture is off".into() }
        else if !allowed { "Waiting for EmberStream to finish starting".into() }
        else if studio_busy { "Paused while Studio is streaming or recording".into() }
        else if ff.is_none() { "Install FFmpeg to enable game capture".into() }
        else {
            match win::foreground_game_window() {
                Some(w) if c.games.matches(&w.exe) => {
                    if self.skipped.as_ref().is_some_and(|s| s.hwnd == w.hwnd && s.pid == w.pid) { "Session stopped; waiting for the game to close".into() }
                    else {
                        self.usage = directory_bytes(&dir);
                        if self.usage >= c.games.max_gib.clamp(1, 500) as u64 * GIB {
                            "Storage limit reached. Free space or raise the limit.".into()
                        } else {
                            match Capture::start(ff.unwrap(), c, w.clone(), &dir) {
                                Ok(capture) => {
                                    self.capture = Some(capture);
                                    self.status = format!("Recording {}", w.title);
                                    return Some(Ok(self.status.clone()));
                                }
                                Err(e) => { self.skipped = Some(w); return Some(Err(e)); }
                            }
                        }
                    }
                }
                _ => "Armed — waiting for a recognized game".into()
            }
        };
        None
    }
    pub fn library_tick(&mut self, ctx: &eframe::egui::Context, c: &Config, ff: Option<&Path>, studio_file: Option<&str>) {
        if self.scan_at.elapsed() >= Duration::from_secs(2) {
            let dir = c.games.folder(&c.record_dir);
            let mut excluded = Vec::new();
            if let Some(c) = &self.capture { excluded.push(c.partial.clone()); }
            if let Some(p) = studio_file { excluded.push(PathBuf::from(p)); }
            self.items = scan_library(&dir, Path::new(&c.record_dir), &excluded);
            self.usage = directory_bytes(&dir);
            self.metadata.retain(|p, _| self.items.iter().any(|i| &i.path == p));
            self.scan_at = Instant::now();
        }
        let received = self.meta_job.as_ref().map(|r| r.try_recv());
        if let Some(Err(mpsc::TryRecvError::Disconnected)) = received { self.meta_job = None; }
        if let Some(Ok(result)) = received {
            self.meta_job = None;
            for (path, bytes, meta) in result {
                let texture = meta.pixels.map(|px| ctx.load_texture(format!("clip:{}", path.display()),
                    eframe::egui::ColorImage::from_rgba_unmultiplied([360, 202], &px), eframe::egui::TextureOptions::LINEAR));
                self.metadata.insert(path, (bytes, meta.seconds, texture));
            }
        }
        if self.meta_job.is_none() {
            if let Some(ff) = ff {
                let batch: Vec<_> = self.items.iter().filter(|i| !self.metadata.get(&i.path).is_some_and(|m| m.0 == i.bytes)).take(4).cloned().collect();
                if !batch.is_empty() {
                    let ff = ff.to_path_buf();
                    let (tx, rx) = mpsc::channel();
                    self.meta_job = Some(rx);
                    std::thread::spawn(move || {
                        let result = batch.iter().map(|i| (i.path.clone(), i.bytes, metadata(&ff, i))).collect();
                        let _ = tx.send(result);
                    });
                }
            }
        }
    }
    pub fn make_clip(&mut self, ff: &Path, item: &Path, dir: &Path, seconds: u32) {
        if self.job.is_some() { return; }
        let source = item.to_owned();
        let target = dir.join(format!("{}_Highlight__{}.mp4", name_for(&clip_name(item)), stamp()));
        let ff = ff.to_owned(); let dir = dir.to_owned();
        self.job_label = format!("Creating {seconds}s highlight…");
        let (tx, rx) = mpsc::channel(); self.job = Some(rx);
        std::thread::spawn(move || {
            let temp = target.with_extension("working");
            let result = fs::create_dir_all(&dir).map_err(|e| e.to_string())
                .and_then(|_| make_mp4(&ff, &source, &temp, Some(seconds)))
                .and_then(|_| fs::rename(&temp, &target).map_err(|e| e.to_string())).map(|_| target);
            let _ = fs::remove_file(temp);
            let _ = tx.send(JobResult::Clip(result));
        });
    }
    pub fn import_video(&mut self, source: PathBuf, dir: PathBuf) {
        if self.job.is_some() || !video_file(&source) { return; }
        let ext = source.extension().unwrap_or_default().to_string_lossy();
        let target = dir.join(format!("{}__{}.{}", name_for(&clip_name(&source)), stamp(), ext));
        self.job_label = "Importing video…".into();
        let (tx, rx) = mpsc::channel(); self.job = Some(rx);
        std::thread::spawn(move || {
            let temp = target.with_extension("working");
            let result = (|| -> Result<PathBuf, String> {
                fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let mut src = fs::File::open(&source).map_err(|e| e.to_string())?;
                let mut dst = fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e| e.to_string())?;
                std::io::copy(&mut src, &mut dst).map_err(|e| e.to_string())?;
                dst.sync_all().map_err(|e| e.to_string())?;
                drop(dst);
                fs::rename(&temp, &target).map_err(|e| e.to_string())?;
                Ok(target)
            })();
            let _ = fs::remove_file(temp);
            let _ = tx.send(JobResult::Import(result));
        });
    }
    pub fn start_share(&mut self, ff: &Path, source: &Path, settings: &Settings) {
        if self.job.is_some() { return; }
        let (ff, source, base, token) = (ff.to_owned(), source.to_owned(), settings.share_base.clone(), self.token.clone());
        self.job_label = "Preparing and uploading MP4…".into();
        let (tx, rx) = mpsc::channel(); self.job = Some(rx);
        std::thread::spawn(move || {
            let result = upload(&ff, &source, &base, &token);
            let _ = tx.send(JobResult::Share(source.to_string_lossy().into_owned(), result));
        });
    }
    pub fn start_revoke(&mut self, key: String, settings: &Settings) {
        if self.job.is_some() { return; }
        let Some(link) = settings.links.get(&key).cloned() else { return };
        let (base, token) = (settings.share_base.clone(), self.token.clone());
        self.job_label = "Revoking share link…".into();
        let (tx, rx) = mpsc::channel(); self.job = Some(rx);
        std::thread::spawn(move || { let _ = tx.send(JobResult::Revoke(key, revoke(&base, &token, &link))); });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn default_is_opt_in_and_matches_exactly() {
        let mut settings = Settings::default();
        assert!(!settings.enabled);
        assert!(settings.matches("robloxplayerbeta.EXE"));
        assert!(!settings.matches("RobloxPlayerBeta.exe.bak"));
        settings.add_game("newgame.exe"); settings.add_game("NEWGAME.EXE");
        assert_eq!(settings.games.iter().filter(|x| x.eq_ignore_ascii_case("newgame.exe")).count(), 1);
    }
    #[test] fn validates_server_and_link_ids() {
        assert_eq!(checked_base("https://clips.example.com/").unwrap(), "https://clips.example.com");
        assert!(checked_base("http://clips.example.com").is_err());
        assert!(checked_base("https://user:pass@clips.example.com").is_err());
        assert!(checked_base("https://clips.example.com/?token=abc").is_err());
        assert!(checked_base("http://127.0.0.1:8787").is_ok());
        assert!(good_id("0123456789abcdef0123456789abcdef"));
        assert!(!good_id("../private"));
    }
    #[test] fn library_excludes_in_progress_and_other_files() {
        let root = std::env::temp_dir().join(format!("ember-games-test-{}", stamp()));
        let games = root.join("games"); fs::create_dir_all(&games).unwrap();
        let open = games.join("game.recording.mkv");
        fs::write(&open, vec![0; 2048]).unwrap();
        let saved = games.join("game.mkv"); fs::write(&saved, vec![0; 2048]).unwrap();
        fs::write(root.join("Studio.mp4"), vec![0; 2048]).unwrap();
        fs::write(root.join("notes.txt"), vec![0; 2048]).unwrap();
        assert_eq!(scan_library(&games, &root, &[open]).len(), 2);
        assert_eq!(scan_library(&games, &root, &[]).iter().filter(|i| i.recovered).count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
