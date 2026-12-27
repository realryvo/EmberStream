//! Source capture and the software compositor. Because frames are mixed here (not inside
//! FFmpeg), scenes can be switched and sources moved while live without dropping the stream.
use crate::config::{Config, Kind, Source};
use crate::{ffmpeg, media, win};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// BGRA pixels.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

#[derive(Default)]
pub struct VideoShared {
    pub program: Option<Arc<Frame>>,
    /// RGBA, downscaled for the UI.
    pub preview: Option<Frame>,
    /// Small RGBA live pictures of each source, for the dock cards.
    pub thumbs: HashMap<u64, Frame>,
    pub errors: HashMap<u64, String>,
    pub ffmpeg: Option<PathBuf>,
    pub render_ms: f32,
    /// Nothing is captured while the start screen or editor is showing.
    pub paused: bool,
}

pub type Video = Arc<Mutex<VideoShared>>;

struct Capture {
    child: Child,
    latest: Arc<Mutex<Option<Arc<Frame>>>>,
    error: Arc<Mutex<String>>,
    delivered: Arc<AtomicBool>,
    /// Kept alive while a video file plays.
    _sound: Option<media::Sound>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Capture methods, best first. Windows.Graphics.Capture does not flicker the mouse
/// cursor (the old GDI method does), so GDI is only the last resort.
fn methods(kind: &Kind) -> usize {
    match kind {
        Kind::Display { .. } => 3,
        Kind::Window { .. } => 2,
        Kind::Webcam { .. } | Kind::Video { .. } => 1,
        _ => 0,
    }
}

fn input_args(src: &Source, fps: u32, method: usize) -> Result<Vec<String>, String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let (w, h) = (src.w, src.h);
    let rate = fps.to_string();
    let scale = format!("scale={w}:{h}:flags=bicubic,format=bgra");
    let gfx = |target: String| {
        s(&["-f", "lavfi", "-i", &format!(
            "gfxcapture={target}:capture_cursor=1:max_framerate={fps}:width={w}:height={h}:resize_mode=scale_aspect,hwdownload,format=bgra"
        )])
    };
    Ok(match &src.kind {
        Kind::Display { x, y, w: dw, h: dh } => {
            let monitors = win::monitors();
            let index = monitors.iter().position(|m| m.x == *x && m.y == *y).ok_or("that display is not connected")?;
            match method {
                0 => gfx(format!("hmonitor={}", monitors[index].handle as u64)),
                1 => s(&["-f", "lavfi", "-i", &format!(
                    "ddagrab=output_idx={index}:framerate={fps}:draw_mouse=1,hwdownload,format=bgra,{scale}"
                )]),
                _ => {
                    let mut a = s(&["-f", "gdigrab", "-framerate", &rate, "-offset_x", &x.to_string(), "-offset_y", &y.to_string(),
                        "-video_size", &format!("{dw}x{dh}"), "-i", "desktop"]);
                    a.extend(s(&["-vf", &scale]));
                    a
                }
            }
        }
        Kind::Window { title } => {
            let hwnd = win::find_window(title).ok_or("waiting for that window to open")?;
            match method {
                0 => gfx(format!("hwnd={}", hwnd as u64)),
                _ => s(&["-f", "gdigrab", "-framerate", &rate, "-i", &format!("title={title}"), "-vf", &scale]),
            }
        }
        Kind::Webcam { device } => {
            s(&["-f", "dshow", "-rtbufsize", "128M", "-i", &format!("video={device}"), "-vf", &scale])
        }
        Kind::Video { path, looping, .. } => {
            let mut a = s(&["-re"]);
            if *looping {
                a.extend(s(&["-stream_loop", "-1"]));
            }
            a.extend(s(&["-i", path, "-map", "0:v:0", "-vf", &format!(
                "fps={fps},scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,format=bgra"
            )]));
            a
        }
        _ => return Err("not a capture source".into()),
    })
}

/// Whether FFmpeg finds a sound track in the file.
fn has_sound(ffmpeg_path: &std::path::Path, file: &str) -> bool {
    ffmpeg::command(ffmpeg_path)
        .args(["-hide_banner", "-i", file])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stderr).lines().any(|l| l.trim_start().starts_with("Stream #") && l.contains("Audio:")))
}

fn spawn_capture(path: &std::path::Path, src: &Source, fps: u32, method: usize, previous: Option<Arc<Frame>>) -> Result<Capture, String> {
    let (w, h) = (src.w, src.h);
    let mut sound = None;
    // Arguments for a second output: the file's sound, sent to the mixer.
    let mut audio: Vec<String> = Vec::new();
    if let Kind::Video { path: file, .. } = &src.kind {
        if !std::path::Path::new(file).is_file() {
            return Err("choose a video file that exists".into());
        }
        if has_sound(path, file) {
            let (handle, address) = media::listen(src.id).map_err(|e| format!("video sound: {e}"))?;
            sound = Some(handle);
            audio = ["-map", "0:a:0", "-ac", "2", "-ar", "48000", "-f", "f32le", &address].map(String::from).to_vec();
        }
    }
    let mut child = ffmpeg::command(path)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-probesize", "10M"])
        .args(input_args(src, fps, method)?)
        .args(["-an", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
        .args(audio)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start FFmpeg: {e}"))?;
    win::adopt(&child);
    let latest = Arc::new(Mutex::new(previous));
    let error = Arc::new(Mutex::new(String::new()));
    let delivered = Arc::new(AtomicBool::new(false));
    let e2 = error.clone();
    ffmpeg::follow_log(child.stderr.take().unwrap(), move |line| *e2.lock().unwrap() = line);
    let mut out = child.stdout.take().unwrap();
    let (l2, d2) = (latest.clone(), delivered.clone());
    std::thread::spawn(move || loop {
        let mut data = vec![0u8; (w * h * 4) as usize];
        if out.read_exact(&mut data).is_err() {
            break;
        }
        *l2.lock().unwrap() = Some(Arc::new(Frame { w, h, data }));
        d2.store(true, Ordering::Relaxed);
    });
    Ok(Capture { child, latest, error, delivered, _sound: sound })
}

pub fn load_font() -> Option<FontVec> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    ["segoeuib.ttf", "segoeui.ttf", "arialbd.ttf", "arial.ttf", "tahoma.ttf"]
        .iter()
        .find_map(|f| FontVec::try_from_vec(std::fs::read(format!("{root}\\Fonts\\{f}")).ok()?).ok())
}

/// Render centered text, shrinking it to fit the box.
pub fn render_text(font: &FontVec, text: &str, color: [u8; 3], w: u32, h: u32) -> Frame {
    let measure = |px: f32| -> f32 {
        let f = font.as_scaled(PxScale::from(px));
        text.chars().map(|c| f.h_advance(f.glyph_id(c))).sum()
    };
    let mut px = h as f32 * 0.85;
    let width = measure(px);
    if width > w as f32 {
        px *= w as f32 / width;
    }
    let f = font.as_scaled(PxScale::from(px));
    let mut data = vec![0u8; (w * h * 4) as usize];
    let mut x = (w as f32 - measure(px)) / 2.0;
    let baseline = (h as f32 - (f.ascent() - f.descent())) / 2.0 + f.ascent();
    for c in text.chars() {
        let glyph = f.glyph_id(c).with_scale_and_position(px, ab_glyph::point(x, baseline));
        x += f.h_advance(f.glyph_id(c));
        if let Some(o) = font.outline_glyph(glyph) {
            let b = o.px_bounds();
            o.draw(|gx, gy, cov| {
                let (tx, ty) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if tx >= 0 && ty >= 0 && (tx as u32) < w && (ty as u32) < h {
                    let i = ((ty as u32 * w + tx as u32) * 4) as usize;
                    let a = (cov.clamp(0.0, 1.0) * 255.0) as u8;
                    if a > data[i + 3] {
                        data[i..i + 4].copy_from_slice(&[color[2], color[1], color[0], a]);
                    }
                }
            });
        }
    }
    Frame { w, h, data }
}

fn render_static(font: &Option<FontVec>, src: &Source) -> Result<Frame, String> {
    let (w, h) = (src.w, src.h);
    match &src.kind {
        Kind::Color { color } => Ok(Frame { w: 1, h: 1, data: vec![color[2], color[1], color[0], 255] }),
        Kind::Text { text, color } => {
            let font = font.as_ref().ok_or("no system font found")?;
            Ok(render_text(font, text, *color, w, h))
        }
        Kind::Image { path } => {
            let img = image::open(path).map_err(|e| format!("image: {e}"))?;
            let mut img = img.resize_exact(w, h, image::imageops::FilterType::Triangle).into_rgba8().into_raw();
            img.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            Ok(Frame { w, h, data: img })
        }
        _ => Err("not a static source".into()),
    }
}

/// Draw `src` into `dst` at the source's rectangle.
fn blit(dst: &mut Frame, src: &Frame, s: &Source, use_alpha: bool) {
    let x0 = s.x.max(0);
    let y0 = s.y.max(0);
    let x1 = (s.x + s.w as i32).min(dst.w as i32);
    let y1 = (s.y + s.h as i32).min(dst.h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let opacity = (s.opacity.clamp(0.0, 1.0) * 256.0) as u32;
    let exact = src.w == s.w && src.h == s.h;
    let xmap: Vec<usize> = (x0..x1)
        .map(|x| ((x - s.x) as u64 * src.w as u64 / s.w as u64) as usize * 4)
        .collect();
    for y in y0..y1 {
        let sy = ((y - s.y) as u64 * src.h as u64 / s.h as u64) as usize;
        let row = &src.data[sy * src.w as usize * 4..(sy + 1) * src.w as usize * 4];
        let d = (y as usize * dst.w as usize + x0 as usize) * 4;
        let out = &mut dst.data[d..d + (x1 - x0) as usize * 4];
        if exact && !use_alpha && opacity == 256 {
            let start = (x0 - s.x) as usize * 4;
            out.copy_from_slice(&row[start..start + out.len()]);
            continue;
        }
        for (px, &sx) in out.chunks_exact_mut(4).zip(&xmap) {
            let a = if use_alpha { (row[sx + 3] as u32 * opacity) / 255 } else { opacity };
            for c in 0..3 {
                px[c] = ((row[sx + c] as u32 * a + px[c] as u32 * (256 - a.min(256))) >> 8) as u8;
            }
            if a >= 255 {
                px[..3].copy_from_slice(&row[sx..sx + 3]);
            }
        }
    }
}

fn preview_of(f: &Frame) -> Frame {
    let w = f.w.min(960);
    let h = (f.h as u64 * w as u64 / f.w as u64) as u32;
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = (y as u64 * f.h as u64 / h as u64) as usize;
        for x in 0..w {
            let i = (sy * f.w as usize + (x as u64 * f.w as u64 / w as u64) as usize) * 4;
            data.extend_from_slice(&[f.data[i + 2], f.data[i + 1], f.data[i], 255]);
        }
    }
    Frame { w, h, data }
}

/// A card-sized RGBA picture of one source, shaped like its box on the canvas.
fn thumb_of(f: &Frame, s: &Source, alpha: bool) -> Frame {
    let fit = (192.0 / s.w as f32).min(108.0 / s.h as f32);
    let w = ((s.w as f32 * fit) as u32).max(1);
    let h = ((s.h as f32 * fit) as u32).max(1);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = (y as u64 * f.h as u64 / h as u64) as usize;
        for x in 0..w {
            let i = (sy * f.w as usize + (x as u64 * f.w as u64 / w as u64) as usize) * 4;
            data.extend_from_slice(&[f.data[i + 2], f.data[i + 1], f.data[i], if alpha { f.data[i + 3] } else { 255 }]);
        }
    }
    Frame { w, h, data }
}

struct Slot {
    key: String,
    capture: Option<Capture>,
    still: Option<Frame>,
    error: String,
    retry_at: Instant,
    /// A new size or target, and when it last changed.
    pending: (String, Instant),
    /// Index into the capture methods for this source.
    method: usize,
}

pub fn start(config: Arc<Mutex<Config>>) -> Video {
    let video: Video = Arc::default();
    let shared = video.clone();
    std::thread::spawn(move || {
        let font = load_font();
        let mut slots: HashMap<u64, Slot> = HashMap::new();
        let mut scene_index = usize::MAX;
        let mut fade: Option<(Arc<Frame>, Option<Instant>, Instant)> = None;
        let mut next = Instant::now();
        let mut tick = 0u64;
        loop {
            let (mut scene, active, w, h, fps, fade_ms) = {
                let c = config.lock().unwrap();
                (c.scenes[c.active].clone(), c.active, c.width, c.height, c.fps.max(1), c.fade_ms)
            };
            let (path, last) = {
                let s = shared.lock().unwrap();
                (s.ffmpeg.clone(), s.program.clone())
            };
            if active != scene_index {
                if scene_index != usize::MAX && fade_ms > 0 {
                    fade = last.map(|f| (f, None, Instant::now()));
                }
                scene_index = active;
            }
            if shared.lock().unwrap().paused {
                // Dropping the slots releases the webcam and stops video files.
                slots.clear();
                std::thread::sleep(Duration::from_millis(100));
                next = Instant::now();
                continue;
            }
            let started = Instant::now();

            // Stop captures that are no longer on screen (before starting new ones, so
            // a webcam is released first).
            slots.retain(|id, _| scene.sources.iter().any(|s| s.id == *id && s.visible));

            let mut frame = Frame { w, h, data: vec![0; (w * h * 4) as usize] };
            frame.data.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            let mut errors = HashMap::new();
            // Cards refresh about ten times a second.
            let cards = tick % (fps as u64 / 10).max(1) == 0;
            let mut thumbs = HashMap::new();
            let mut ready = true;
            for src in scene.sources.iter_mut().filter(|s| s.visible) {
                // Video files decode at canvas size, so moving or resizing the box
                // does not restart them.
                let mut decode = src.clone();
                if matches!(src.kind, Kind::Video { .. }) {
                    (decode.w, decode.h) = (w, h);
                }
                let capture = methods(&src.kind) > 0;
                let key = format!("{:?}|{}x{}|{fps}|{:?}", src.kind, decode.w, decode.h, path);
                let slot = slots.entry(src.id).or_insert_with(|| Slot {
                    key: String::new(),
                    capture: None,
                    still: None,
                    error: String::new(),
                    retry_at: Instant::now(),
                    pending: (String::new(), Instant::now()),
                    method: 0,
                });
                let changed = slot.key != key;
                if capture {
                    // A video that played through once holds its last frame.
                    let once = matches!(src.kind, Kind::Video { looping: false, .. });
                    let exited = slot.capture.as_mut().is_some_and(|c| match c.child.try_wait() {
                        Ok(Some(status)) => !(once && status.success()),
                        _ => false,
                    });
                    if exited {
                        let c = slot.capture.take().unwrap();
                        slot.error = c.error.lock().unwrap().clone();
                        if !c.delivered.load(Ordering::Relaxed) && slot.method + 1 < methods(&src.kind) {
                            // This method does not work here; try the next one right away.
                            slot.method += 1;
                            slot.retry_at = Instant::now();
                        } else {
                            slot.retry_at = Instant::now() + Duration::from_secs(3);
                        }
                    }
                    // While a capture is being resized, wait until the size settles before
                    // restarting it. The compositor stretches the old frames meanwhile.
                    if slot.pending.0 != key {
                        slot.pending = (key.clone(), Instant::now());
                    }
                    let settled = slot.capture.is_none() || slot.pending.1.elapsed() > Duration::from_millis(350);
                    if (changed && settled) || (slot.capture.is_none() && Instant::now() >= slot.retry_at) {
                        let previous = slot.capture.take().and_then(|c| c.latest.lock().unwrap().clone());
                        slot.key = key;
                        match &path {
                            Some(p) => match spawn_capture(p, &decode, fps, slot.method, previous) {
                                Ok(c) => slot.capture = Some(c),
                                Err(e) => {
                                    slot.error = e;
                                    slot.retry_at = Instant::now() + Duration::from_secs(3);
                                }
                            },
                            None => slot.error = "FFmpeg is not installed yet".into(),
                        }
                    }
                    match slot.capture.as_ref().and_then(|c| c.latest.lock().unwrap().clone()) {
                        Some(f) => {
                            slot.error.clear();
                            blit(&mut frame, &f, src, false);
                            if cards {
                                thumbs.insert(src.id, thumb_of(&f, src, false));
                            }
                        }
                        None => ready = false,
                    }
                } else {
                    if changed {
                        slot.key = key;
                        match render_static(&font, src) {
                            Ok(f) => {
                                slot.still = Some(f);
                                slot.error.clear();
                            }
                            Err(e) => {
                                slot.still = None;
                                slot.error = e;
                            }
                        }
                    }
                    if let Some(f) = &slot.still {
                        blit(&mut frame, f, src, true);
                        if cards {
                            thumbs.insert(src.id, thumb_of(f, src, true));
                        }
                    }
                }
                if !slot.error.is_empty() {
                    errors.insert(src.id, slot.error.clone());
                }
            }

            // Scene transition: hold the old picture until the new captures deliver, then fade.
            if let Some((old, begun, asked)) = &mut fade {
                if begun.is_none() && (ready || asked.elapsed() > Duration::from_millis(1500)) {
                    *begun = Some(Instant::now());
                }
                let t = begun.map(|b| b.elapsed().as_secs_f32() * 1000.0 / fade_ms.max(1) as f32).unwrap_or(0.0);
                if t >= 1.0 || old.data.len() != frame.data.len() {
                    fade = None;
                } else {
                    let a = (t * 256.0) as u32;
                    for (n, o) in frame.data.iter_mut().zip(&old.data) {
                        *n = ((*n as u32 * a + *o as u32 * (256 - a)) >> 8) as u8;
                    }
                }
            }

            let frame = Arc::new(frame);
            // The UI only needs about 30 previews a second.
            let preview = (fps <= 30 || tick % 2 == 0).then(|| preview_of(&frame));
            tick += 1;
            {
                let mut s = shared.lock().unwrap();
                s.program = Some(frame);
                if preview.is_some() {
                    s.preview = preview;
                }
                s.errors = errors;
                s.thumbs.extend(thumbs);
                s.render_ms = started.elapsed().as_secs_f32() * 1000.0;
            }
            next += Duration::from_secs_f64(1.0 / fps as f64);
            match next.checked_duration_since(Instant::now()) {
                Some(d) => std::thread::sleep(d),
                None => next = Instant::now(),
            }
        }
    });
    video
}
