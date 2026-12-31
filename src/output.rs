//! Recording, and multistreaming that encodes once and relays to every platform.
use crate::audio::{self, Audio};
use crate::config::Config;
use crate::video::Video;
use crate::{ffmpeg, win};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Stats {
    pub frames: AtomicU64,
    pub behind: AtomicU64,
    /// Frames that could not be handed to the encoder on time.
    pub late: AtomicU64,
    pub log: Mutex<Vec<String>>,
}

impl Stats {
    fn tail(&self) -> String {
        let log = self.log.lock().unwrap();
        log.iter().rev().take(3).rev().map(String::as_str).collect::<Vec<_>>().join(" | ")
    }
}

/// Collect FFmpeg's progress and errors, hiding stream keys.
fn watch(child: &mut Child, secrets: Vec<String>) -> Arc<Stats> {
    let stats = Arc::new(Stats::default());
    let s = stats.clone();
    ffmpeg::follow_log(child.stderr.take().unwrap(), move |line| {
        if let Some(rest) = line.strip_prefix("frame=") {
            if let Some(n) = rest.split_whitespace().next().and_then(|n| n.parse().ok()) {
                s.frames.store(n, Ordering::Relaxed);
            }
            return;
        }
        // Relays copy the stream, and their progress lines start with "size=".
        if line.starts_with("size=") {
            if !line.contains("time=N/A") {
                s.frames.store(1, Ordering::Relaxed);
            }
            return;
        }
        let line = secrets.iter().filter(|k| !k.is_empty()).fold(line, |l, k| l.replace(k.as_str(), "••••"));
        let mut log = s.log.lock().unwrap();
        log.push(line);
        if log.len() > 40 {
            log.remove(0);
        }
    });
    stats
}

pub(crate) fn encoder_args(c: &Config) -> Vec<String> {
    let kb = format!("{}k", c.video_kbps);
    let mut a: Vec<String> = vec!["-c:v".into(), c.encoder.clone()];
    let extra: &[&str] = match c.encoder.as_str() {
        "libx264" => &["-preset", "veryfast", "-tune", "zerolatency"],
        "h264_nvenc" => &["-preset", "p4", "-rc", "cbr"],
        "h264_amf" => &["-usage", "transcoding", "-rc", "cbr"],
        "h264_qsv" => &["-preset", "veryfast"],
        _ => &[],
    };
    a.extend(extra.iter().map(|s| s.to_string()));
    for (k, v) in [
        ("-b:v", kb.clone()),
        ("-maxrate", kb),
        ("-bufsize", format!("{}k", c.video_kbps * 2)),
        ("-g", (c.fps * 2).to_string()),
        ("-pix_fmt", if c.encoder == "h264_qsv" { "nv12".into() } else { "yuv420p".into() }),
        ("-c:a", "aac".into()),
        ("-b:a", format!("{}k", c.audio_kbps)),
        ("-ar", "48000".into()),
    ] {
        a.push(k.into());
        a.push(v);
    }
    a
}

/// An FFmpeg process that encodes the mixed picture and sound.
pub struct Encoder {
    child: Child,
    stop: Arc<AtomicBool>,
    pub started: Instant,
    pub stats: Arc<Stats>,
    stopping: Option<Instant>,
}

impl Encoder {
    fn start(path: &Path, c: &Config, output: &[String], video: Video, audio: &Audio, piped: bool) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let (w, h, fps) = (c.width, c.height, c.fps);
        let mut child = ffmpeg::command(path)
            .args(["-hide_banner", "-loglevel", "warning", "-stats", "-y"])
            .args(["-thread_queue_size", "1024", "-probesize", "32", "-analyzeduration", "0"])
            .args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", &format!("tcp://127.0.0.1:{port}")])
            .args(["-thread_queue_size", "64", "-probesize", "32", "-analyzeduration", "0"])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "pipe:0"])
            .args(["-map", "1:v", "-map", "0:a"])
            .args(encoder_args(c))
            .args(output)
            .stdin(Stdio::piped())
            .stdout(if piped { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start FFmpeg: {e}"))?;
        win::adopt(&child);
        let stats = watch(&mut child, vec![]);

        let stop = Arc::new(AtomicBool::new(false));
        let mut stdin = child.stdin.take().unwrap();
        let (stop2, stats2) = (stop.clone(), stats.clone());
        let rx = audio::subscribe(audio);
        std::thread::spawn(move || {
            // Wait for FFmpeg to open the audio socket so both clocks start together.
            let begin = Instant::now();
            let mut socket = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(_) if !stop2.load(Ordering::Relaxed) && begin.elapsed() < Duration::from_secs(15) => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(_) => return,
                }
            };
            let _ = socket.set_nonblocking(false);
            while rx.try_recv().is_ok() {}
            let stop3 = stop2.clone();
            std::thread::spawn(move || {
                while !stop3.load(Ordering::Relaxed) {
                    let Ok(chunk) = rx.recv_timeout(Duration::from_millis(500)) else { continue };
                    if socket.write_all(&chunk).is_err() {
                        break;
                    }
                }
            });
            let clock = Instant::now();
            let mut sent = 0u64;
            while !stop2.load(Ordering::Relaxed) {
                let due = (clock.elapsed().as_secs_f64() * fps as f64) as u64 + 1;
                stats2.behind.store(due.saturating_sub(sent), Ordering::Relaxed);
                if sent >= due {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                let frame = video.lock().unwrap().program.clone();
                match frame {
                    Some(f) if f.w == w && f.h == h => {
                        if stdin.write_all(&f.data).is_err() {
                            break;
                        }
                        sent += 1;
                        // Ignore the first seconds, while the encoder is still starting.
                        if due > sent + 2 && clock.elapsed() > Duration::from_secs(3) {
                            stats2.late.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            // Dropping stdin and the socket tells FFmpeg to finish cleanly.
        });

        Ok(Self { child, stop, started: Instant::now(), stats, stopping: None })
    }

    pub fn record(path: &Path, c: &Config, file: &str, video: Video, audio: &Audio) -> Result<Self, String> {
        // MKV survives crashes and power cuts; MP4 does not.
        let output = ["-f".to_string(), "matroska".into(), file.to_string()];
        Self::start(path, c, &output, video, audio, false)
    }

    pub fn request_stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.stopping.get_or_insert_with(Instant::now);
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    /// None while running. Some(Ok) after a requested stop, Some(Err) if it failed.
    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if let Some(t) = self.stopping {
            if t.elapsed() > Duration::from_secs(8) {
                let _ = self.child.kill();
            }
        }
        let status = self.child.try_wait().ok()??;
        self.stop.store(true, Ordering::Relaxed);
        if self.stopping.is_some() {
            return Some(Ok(()));
        }
        Some(Err(format!("FFmpeg stopped ({status}). {}", self.stats.tail())))
    }

    pub fn finish(&mut self) {
        self.request_stop();
        while self.poll().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[derive(Clone)]
pub struct Endpoint {
    pub name: &'static str,
    pub server: String,
    pub key: String,
}

/// A platform's upload queue and the number of chunks waiting in it.
type Slot = (SyncSender<Arc<Vec<u8>>>, Arc<AtomicUsize>);
type Feed = Arc<Mutex<Vec<Option<Slot>>>>;
const QUEUE: usize = 600;

/// Copies the already encoded stream to one platform.
struct Relay {
    endpoint: Endpoint,
    child: Option<Child>,
    stats: Arc<Stats>,
    retry_at: Instant,
    failures: u32,
    since: Instant,
    error: String,
}

pub enum Health {
    Connecting,
    Live,
    Retrying(String),
    Failed(String),
}

const MAX_FAILURES: u32 = 5;

impl Relay {
    fn connect(&mut self, path: &Path, feed: &Feed, index: usize) {
        let e = &self.endpoint;
        let url = if e.key.is_empty() {
            e.server.clone()
        } else {
            format!("{}/{}", e.server.trim_end_matches('/'), e.key)
        };
        let spawned = ffmpeg::command(path)
            .args(["-hide_banner", "-loglevel", "warning", "-stats"])
            .args(["-fflags", "nobuffer", "-probesize", "500000", "-analyzeduration", "1000000", "-f", "mpegts", "-i", "pipe:0"])
            .args(["-map", "0", "-c", "copy", "-bsf:a", "aac_adtstoasc", "-f", "flv", "-flvflags", "no_duration_filesize"])
            .arg(url)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(err) => {
                self.error = err.to_string();
                self.failures = MAX_FAILURES;
                return;
            }
        };
        win::adopt(&child);
        self.stats = watch(&mut child, vec![e.key.clone()]);
        let mut stdin = child.stdin.take().unwrap();
        let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(QUEUE);
        let waiting = Arc::new(AtomicUsize::new(0));
        let drained = waiting.clone();
        std::thread::spawn(move || {
            for chunk in rx {
                if stdin.write_all(&chunk).is_err() {
                    break;
                }
                drained.fetch_sub(1, Ordering::Relaxed);
            }
        });
        feed.lock().unwrap()[index] = Some((tx, waiting));
        self.child = Some(child);
        self.since = Instant::now();
    }
}

pub struct Stream {
    pub encoder: Encoder,
    path: PathBuf,
    relays: Vec<Relay>,
    feed: Feed,
    bytes: Arc<AtomicU64>,
}

fn fan_out(mut from: ChildStdout, feed: Feed, bytes: Arc<AtomicU64>) {
    let mut buf = vec![0u8; 188 * 100];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        bytes.fetch_add(n as u64, Ordering::Relaxed);
        let chunk = Arc::new(buf[..n].to_vec());
        for slot in feed.lock().unwrap().iter_mut() {
            // A platform that cannot keep up is dropped (and reconnected), so it never
            // slows down the others.
            let full = slot.as_ref().is_some_and(|(tx, waiting)| {
                waiting.fetch_add(1, Ordering::Relaxed);
                tx.try_send(chunk.clone()).is_err()
            });
            if full {
                *slot = None;
            }
        }
    }
    feed.lock().unwrap().iter_mut().for_each(|s| *s = None);
}

impl Stream {
    pub fn start(path: &Path, c: &Config, endpoints: Vec<Endpoint>, video: Video, audio: &Audio) -> Result<Self, String> {
        let output: Vec<String> = ["-bsf:v", "dump_extra", "-f", "mpegts", "-mpegts_flags", "resend_headers", "-flush_packets", "1", "pipe:1"]
            .map(String::from)
            .to_vec();
        let mut encoder = Encoder::start(path, c, &output, video, audio, true)?;
        let feed: Feed = Arc::new(Mutex::new((0..endpoints.len()).map(|_| None).collect()));
        let mut relays: Vec<Relay> = endpoints
            .into_iter()
            .map(|endpoint| Relay {
                endpoint,
                child: None,
                stats: Arc::default(),
                retry_at: Instant::now(),
                failures: 0,
                since: Instant::now(),
                error: String::new(),
            })
            .collect();
        for (i, r) in relays.iter_mut().enumerate() {
            r.connect(path, &feed, i);
        }
        let out = encoder.child.stdout.take().unwrap();
        let f2 = feed.clone();
        let bytes = Arc::new(AtomicU64::new(0));
        let b2 = bytes.clone();
        std::thread::spawn(move || fan_out(out, f2, b2));
        Ok(Self { encoder, path: path.to_path_buf(), relays, feed, bytes })
    }

    /// Total encoded bytes, and how full the fullest upload queue is (0..1).
    pub fn upload(&self) -> (u64, f32) {
        let waiting = self.feed.lock().unwrap().iter().flatten().map(|s| s.1.load(Ordering::Relaxed)).max().unwrap_or(0);
        (self.bytes.load(Ordering::Relaxed), (waiting as f32 / QUEUE as f32).min(1.0))
    }

    pub fn health(&self) -> Vec<(&'static str, Health)> {
        self.relays
            .iter()
            .map(|r| {
                let health = if r.child.is_some() {
                    if r.stats.frames.load(Ordering::Relaxed) > 0 { Health::Live } else { Health::Connecting }
                } else if r.failures >= MAX_FAILURES {
                    Health::Failed(r.error.clone())
                } else {
                    Health::Retrying(r.error.clone())
                };
                (r.endpoint.name, health)
            })
            .collect()
    }

    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if let Some(result) = self.encoder.poll() {
            self.feed.lock().unwrap().iter_mut().for_each(|s| *s = None);
            for r in &mut self.relays {
                if let Some(mut child) = r.child.take() {
                    // Give each connection a moment to close properly.
                    let began = Instant::now();
                    while matches!(child.try_wait(), Ok(None)) && began.elapsed() < Duration::from_secs(2) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            return Some(result);
        }
        if self.encoder.is_stopping() {
            return None;
        }
        for (i, r) in self.relays.iter_mut().enumerate() {
            match &mut r.child {
                Some(child) => {
                    let dropped = self.feed.lock().unwrap()[i].is_none();
                    if dropped || matches!(child.try_wait(), Ok(Some(_))) {
                        let _ = child.kill();
                        let _ = child.wait();
                        r.child = None;
                        self.feed.lock().unwrap()[i] = None;
                        // A connection that lasted a minute earns a fresh set of retries.
                        r.failures = if r.since.elapsed() > Duration::from_secs(60) { 1 } else { r.failures + 1 };
                        r.error = if dropped { "upload too slow".into() } else { r.stats.tail() };
                        r.retry_at = Instant::now() + Duration::from_secs(3);
                    }
                }
                None if r.failures < MAX_FAILURES && Instant::now() >= r.retry_at => r.connect(&self.path, &self.feed, i),
                None => {}
            }
        }
        None
    }

    pub fn finish(&mut self) {
        self.encoder.request_stop();
        while self.poll().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
