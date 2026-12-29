//! The video editor's engine: the project file, the FFmpeg filter graph that both the
//! preview and the export use, preview playback and export.
use crate::{ffmpeg, win};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const FILTERS: [&str; 10] = ["None", "Black & white", "Sepia", "Vivid", "Warm", "Cool", "Invert", "Blur", "Sharpen", "Vignette"];
const PHOTOS: [&str; 4] = ["png", "jpg", "jpeg", "bmp"];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Clip {
    pub path: String,
    pub photo: bool,
    /// Length of the source file in seconds.
    pub source_len: f64,
    pub has_sound: bool,
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    pub volume: f32,
    pub muted: bool,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Blend with the clip before this one, in seconds.
    pub crossfade: f64,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub filter: usize,
    pub quarter_turns: u8,
    pub mirror: bool,
    /// Crop to fill the frame instead of showing black bars.
    pub fill: bool,
    pub title: String,
    /// 0 top, 1 middle, 2 bottom.
    pub title_at: u8,
    pub title_color: [u8; 3],
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            path: String::new(), photo: false, source_len: 0.0, has_sound: false, start: 0.0, end: 0.0, speed: 1.0,
            volume: 1.0, muted: false, fade_in: 0.0, fade_out: 0.0, crossfade: 0.0, brightness: 0.0, contrast: 1.0,
            saturation: 1.0, filter: 0, quarter_turns: 0, mirror: false, fill: false, title: String::new(), title_at: 2,
            title_color: [255, 255, 255],
        }
    }
}

impl Clip {
    /// Length on the timeline.
    pub fn len(&self) -> f64 {
        ((self.end - self.start) / self.speed.max(0.25)).max(0.1)
    }

    pub fn name(&self) -> String {
        Path::new(&self.path).file_stem().map_or("clip".into(), |n| n.to_string_lossy().into_owned())
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Project {
    pub clips: Vec<Clip>,
    /// Everything imported, whether or not it is on the timeline.
    #[serde(default)]
    pub media: Vec<Clip>,
    pub music: String,
    pub music_volume: f32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Default for Project {
    fn default() -> Self {
        Self { clips: vec![], media: vec![], music: String::new(), music_volume: 0.35, width: 1920, height: 1080, fps: 30 }
    }
}

impl Project {
    /// How long clip `i` overlaps the one before it.
    pub fn overlap(&self, i: usize) -> f64 {
        if i == 0 || i >= self.clips.len() {
            return 0.0;
        }
        let limit = self.clips[i].len().min(self.clips[i - 1].len()) * 0.45;
        self.clips[i].crossfade.clamp(0.0, limit)
    }

    /// Where clip `i` begins on the timeline.
    pub fn begins(&self, i: usize) -> f64 {
        (0..i).map(|k| self.clips[k].len() - self.overlap(k + 1)).sum()
    }

    pub fn duration(&self) -> f64 {
        let n = self.clips.len();
        if n == 0 { 0.0 } else { self.begins(n - 1) + self.clips[n - 1].len() }
    }

    /// The clip showing at `t` (the earlier one during a crossfade).
    pub fn clip_at(&self, t: f64) -> usize {
        let mut i = 0;
        while i + 1 < self.clips.len() && t >= self.begins(i + 1) + self.overlap(i + 1) {
            i += 1;
        }
        i
    }

    /// Cut the clip under `t` in two. Returns the index of the second half.
    pub fn split(&mut self, t: f64) -> Option<usize> {
        if self.clips.is_empty() {
            return None;
        }
        let i = self.clip_at(t);
        let into = t - self.begins(i);
        if into < 0.1 || self.clips[i].len() - into < 0.1 {
            return None;
        }
        let mut second = self.clips[i].clone();
        let cut = second.start + into * second.speed;
        second.start = cut;
        second.fade_in = 0.0;
        second.crossfade = 0.0;
        self.clips[i].end = cut;
        self.clips[i].fade_out = 0.0;
        self.clips.insert(i + 1, second);
        Some(i + 1)
    }
}

/// Read a media file's length and whether it has sound.
pub fn probe(ffmpeg_path: &Path, file: &str) -> Result<Clip, String> {
    let photo = Path::new(file).extension().is_some_and(|e| PHOTOS.iter().any(|p| e.eq_ignore_ascii_case(p)));
    let out = ffmpeg::command(ffmpeg_path)
        .args(["-hide_banner", "-i", file])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stderr);
    let stream = |kind: &str| text.lines().any(|l| l.trim_start().starts_with("Stream #") && l.contains(kind));
    if !stream("Video:") {
        return Err("that file has no picture FFmpeg can read".into());
    }
    let mut clip = Clip { path: file.into(), photo, has_sound: !photo && stream("Audio:"), ..Clip::default() };
    if photo {
        clip.source_len = 3600.0;
        clip.end = 5.0;
    } else {
        let time = text.split("Duration: ").nth(1).and_then(|s| s.split(',').next()).ok_or("unknown length")?;
        let seconds = time.split(':').try_fold(0.0, |total, part| part.trim().parse::<f64>().map(|v| total * 60.0 + v));
        clip.source_len = seconds.map_err(|_| "unknown length")?;
        clip.end = clip.source_len;
    }
    Ok(clip)
}

pub struct Graph {
    pub inputs: Vec<String>,
    pub filter: String,
    pub duration: f64,
}

fn effect(filter: usize) -> &'static str {
    match filter {
        1 => ",hue=s=0",
        2 => ",colorchannelmixer=.393:.769:.189:0:.349:.686:.168:0:.272:.534:.131",
        3 => ",eq=saturation=1.45:contrast=1.08",
        4 => ",colorbalance=rs=.14:bs=-.14:rm=.08:bm=-.08",
        5 => ",colorbalance=rs=-.14:bs=.14:rm=-.08:bm=.08",
        6 => ",negate",
        7 => ",gblur=sigma=8",
        8 => ",unsharp=5:5:1.2",
        9 => ",vignette",
        _ => "",
    }
}

/// The graph for the timeline from clip `first` to the end, ending in [v] and [a].
/// `titles[i]` is a full-width picture of clip `i`'s title.
pub fn graph(p: &Project, first: usize, w: u32, h: u32, fps: u32, titles: &[Option<PathBuf>]) -> Graph {
    let mut inputs: Vec<String> = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut count = 0;
    let mut input = |args: &[&str]| {
        inputs.extend(args.iter().map(|s| s.to_string()));
        count += 1;
        count - 1
    };
    let mut length = 0.0;
    let (mut video, mut audio) = (String::new(), String::new());
    for (i, clip) in p.clips.iter().enumerate().skip(first) {
        let d = clip.len();
        let span = format!("{:.3}", clip.end - clip.start);
        let n = if clip.photo {
            input(&["-loop", "1", "-framerate", &fps.to_string(), "-t", &span, "-i", &clip.path])
        } else {
            input(&["-ss", &format!("{:.3}", clip.start), "-t", &span, "-i", &clip.path])
        };
        let mut v = format!("[{n}:v]setpts=(PTS-STARTPTS)/{:.4},fps={fps}", clip.speed);
        v += ["", ",transpose=1", ",hflip,vflip", ",transpose=2"][clip.quarter_turns as usize % 4];
        if clip.mirror {
            v += ",hflip";
        }
        v += &if clip.fill {
            format!(",scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}")
        } else {
            format!(",scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2")
        };
        v += &format!(",setsar=1,eq=brightness={:.3}:contrast={:.3}:saturation={:.3}", clip.brightness, clip.contrast, clip.saturation);
        v += effect(clip.filter);
        if let Some(Some(title)) = titles.get(i) {
            let t = input(&["-i", &title.to_string_lossy()]);
            let y = ["H*0.06", "(H-h)/2", "H-h-H*0.06"][clip.title_at.min(2) as usize];
            v += &format!("[pre{i}];[pre{i}][{t}:v]overlay=0:{y}");
        }
        if clip.fade_in > 0.0 {
            v += &format!(",fade=t=in:st=0:d={:.3}", clip.fade_in.min(d));
        }
        if clip.fade_out > 0.0 {
            v += &format!(",fade=t=out:st={:.3}:d={:.3}", (d - clip.fade_out).max(0.0), clip.fade_out.min(d));
        }
        // Hold the last frame if the file runs short, then cut to the exact length.
        v += &format!(",tpad=stop_mode=clone:stop_duration=1,trim=duration={d:.3},setpts=PTS-STARTPTS,format=yuv420p,settb=AVTB[v{i}]");
        parts.push(v);

        let mut a = if clip.has_sound && !clip.muted {
            let mut a = format!("[{n}:a]asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo");
            let mut speed = clip.speed;
            while speed < 0.5 {
                a += ",atempo=0.5";
                speed /= 0.5;
            }
            a += &format!(",atempo={speed:.4},volume={:.3}", clip.volume);
            if clip.fade_in > 0.0 {
                a += &format!(",afade=t=in:st=0:d={:.3}", clip.fade_in.min(d));
            }
            if clip.fade_out > 0.0 {
                a += &format!(",afade=t=out:st={:.3}:d={:.3}", (d - clip.fade_out).max(0.0), clip.fade_out.min(d));
            }
            a + ",apad"
        } else {
            "anullsrc=r=48000:cl=stereo,aformat=sample_fmts=fltp".into()
        };
        a += &format!(",atrim=duration={d:.3},asetpts=PTS-STARTPTS[a{i}]");
        parts.push(a);

        if i == first {
            (video, audio, length) = (format!("v{i}"), format!("a{i}"), d);
            continue;
        }
        let over = p.overlap(i);
        if over > 0.01 {
            parts.push(format!("[{video}][v{i}]xfade=transition=fade:duration={over:.3}:offset={:.3},settb=AVTB[jv{i}]", length - over));
            parts.push(format!("[{audio}][a{i}]acrossfade=d={over:.3}[ja{i}]"));
        } else {
            parts.push(format!("[{video}][v{i}]concat=n=2:v=1:a=0,fps={fps},settb=AVTB[jv{i}]"));
            parts.push(format!("[{audio}][a{i}]concat=n=2:v=0:a=1[ja{i}]"));
        }
        (video, audio, length) = (format!("jv{i}"), format!("ja{i}"), length + d - over);
    }
    parts.push(format!("[{video}]null[v]"));
    if p.music.is_empty() {
        parts.push(format!("[{audio}]anull[a]"));
    } else {
        let from = format!("{:.3}", p.begins(first));
        let m = input(&["-stream_loop", "-1", "-ss", &from, "-i", &p.music]);
        parts.push(format!(
            "[{m}:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={:.3},atrim=duration={length:.3},asetpts=PTS-STARTPTS[music]",
            p.music_volume
        ));
        parts.push(format!("[{audio}][music]amix=inputs=2:duration=first:normalize=0[a]"));
    }
    Graph { inputs, filter: parts.join(";"), duration: length }
}

fn base(path: &Path, g: &Graph) -> std::process::Command {
    let mut c = ffmpeg::command(path);
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]).args(&g.inputs).args(["-filter_complex", &g.filter]);
    c
}

/// One RGBA frame, `at` seconds into the graph.
pub fn still(path: &Path, g: &Graph, at: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let at = format!("{:.3}", at.clamp(0.0, (g.duration - 0.05).max(0.0)));
    let out = base(path, g)
        .args(["-map", "[v]", "-ss", &at, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        // The sound has to go somewhere; throw it away.
        .args(["-map", "[a]", "-t", "0.1", "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.stdout.len() == (w * h * 4) as usize {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("no picture").to_string())
    }
}

/// A small picture of a file at `at` seconds.
pub fn thumbnail(path: &Path, file: &str, at: f64) -> Option<Vec<u8>> {
    let out = ffmpeg::command(path)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{at:.3}"), "-i", file])
        .args(["-frames:v", "1", "-vf", "scale=96:54:force_original_aspect_ratio=increase,crop=96:54", "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    (out.stdout.len() == 96 * 54 * 4).then_some(out.stdout)
}

/// Plays a graph: pictures land in `frame`, sound goes to the default speakers.
pub struct Player {
    stop: Arc<AtomicBool>,
    pub frame: Arc<Mutex<Option<Vec<u8>>>>,
    shown: Arc<AtomicU32>,
    pub done: Arc<AtomicBool>,
}

impl Player {
    pub fn start(path: &Path, g: &Graph, at: f64, w: u32, h: u32, fps: u32) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = format!("tcp://{}", listener.local_addr().map_err(|e| e.to_string())?);
        let at = format!("{at:.3}");
        let mut child = base(path, g)
            .args(["-map", "[v]", "-ss", &at, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
            .args(["-map", "[a]", "-ss", &at, "-ac", "2", "-ar", "48000", "-f", "f32le", &address])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        win::adopt(&child);
        let player = Player { stop: Arc::default(), frame: Arc::default(), shown: Arc::default(), done: Arc::default() };

        let stop = player.stop.clone();
        std::thread::spawn(move || {
            let stream = loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            let _ = stream.set_nonblocking(false);
            let queue: crate::audio::Queue = Arc::default();
            // The speaker stream has to live on the thread that made it.
            let speakers = crate::audio::open_monitor(&cpal::default_host(), queue.clone());
            let mut stream = BufReader::new(stream);
            let mut raw = [0u8; 8];
            while !stop.load(Ordering::Relaxed) && stream.read_exact(&mut raw).is_ok() {
                if speakers.is_none() {
                    continue;
                }
                let sample = [0, 4].map(|i| f32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]));
                loop {
                    let mut q = queue.lock().unwrap();
                    if q.len() < 9_600 || stop.load(Ordering::Relaxed) {
                        q.push_back(sample);
                        break;
                    }
                    drop(q);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            while !stop.load(Ordering::Relaxed) && !queue.lock().unwrap().is_empty() && speakers.is_some() {
                std::thread::sleep(Duration::from_millis(20));
                if queue.lock().unwrap().len() < 2_400 {
                    break;
                }
            }
        });

        let mut out = child.stdout.take().ok_or("no output")?;
        let (stop, frame, shown, done) = (player.stop.clone(), player.frame.clone(), player.shown.clone(), player.done.clone());
        std::thread::spawn(move || {
            let mut began: Option<Instant> = None;
            let mut n = 0u32;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            while !stop.load(Ordering::Relaxed) && out.read_exact(&mut buf).is_ok() {
                let began = *began.get_or_insert_with(Instant::now);
                let due = began + Duration::from_secs_f64(n as f64 / fps as f64);
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
                *frame.lock().unwrap() = Some(buf.clone());
                n += 1;
                shown.store(n, Ordering::Relaxed);
            }
            done.store(true, Ordering::Relaxed);
            let _ = child.kill();
            let _ = child.wait();
        });
        Ok(player)
    }

    /// Seconds played since it started.
    pub fn elapsed(&self, fps: u32) -> f64 {
        self.shown.load(Ordering::Relaxed) as f64 / fps as f64
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// An export running in the background.
pub struct Export {
    pub file: PathBuf,
    /// 0..1000
    pub progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    pub result: Arc<Mutex<Option<Result<(), String>>>>,
}

impl Export {
    pub fn start(path: &Path, g: Graph, encoder: &str, file: PathBuf) -> Result<Self, String> {
        let quality: &[&str] = match encoder {
            "libx264" => &["-preset", "medium", "-crf", "19"],
            "h264_nvenc" => &["-preset", "p5", "-cq", "21", "-b:v", "0"],
            _ => &["-b:v", "14M"],
        };
        let mut child = base(path, &g)
            .args(["-map", "[v]", "-map", "[a]", "-c:v", encoder])
            .args(quality)
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", "-progress", "pipe:1", "-nostats"])
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        win::adopt(&child);
        let export = Export { file, progress: Arc::default(), cancel: Arc::default(), result: Arc::default() };
        let (progress, cancel, result) = (export.progress.clone(), export.cancel.clone(), export.result.clone());
        let output = export.file.clone();
        let errors: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let e2 = errors.clone();
        ffmpeg::follow_log(child.stderr.take().ok_or("no log")?, move |line| {
            let mut e = e2.lock().unwrap();
            e.push_back(line);
            if e.len() > 4 {
                e.pop_front();
            }
        });
        let out = child.stdout.take().ok_or("no output")?;
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                    progress.store((us / 1e6 / g.duration * 1000.0).clamp(0.0, 999.0) as u32, Ordering::Relaxed);
                }
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&output);
                *result.lock().unwrap() = Some(Err("cancelled".into()));
                return;
            }
            let ok = child.wait().is_ok_and(|s| s.success());
            std::thread::sleep(Duration::from_millis(100));
            let message = errors.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
            *result.lock().unwrap() = Some(if ok { Ok(()) } else { Err(message) });
        });
        Ok(export)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) {
        assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).status().unwrap().success());
    }

    #[test]
    fn split_keeps_the_length() {
        let mut p = Project { clips: vec![Clip { end: 10.0, speed: 2.0, ..Clip::default() }], ..Project::default() };
        assert_eq!(p.split(2.0), Some(1));
        assert_eq!((p.clips[0].end, p.clips[1].start), (4.0, 4.0));
        assert!((p.duration() - 5.0).abs() < 1e-9);
    }

    /// Renders every filter, a crossfade, speed changes, a photo, a title and music.
    #[test]
    fn exports_a_real_video() {
        let ff = Path::new("ffmpeg");
        let dir = std::env::temp_dir().join("ember-edit-test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: &str| dir.join(n).to_string_lossy().into_owned();
        let (a, b, pic, music, title) = (file("a b.mp4"), file("silent.mp4"), file("pic.png"), file("music.wav"), dir.join("t.png"));
        run(&["-f", "lavfi", "-i", "testsrc2=s=320x240:r=25:d=4", "-f", "lavfi", "-i", "sine=d=4", "-shortest", "-pix_fmt", "yuv420p", &a]);
        run(&["-f", "lavfi", "-i", "color=c=red:s=640x360:r=30:d=3", "-pix_fmt", "yuv420p", &b]);
        run(&["-f", "lavfi", "-i", "color=c=blue:s=400x400", "-frames:v", "1", &pic]);
        run(&["-f", "lavfi", "-i", "sine=f=200:d=2", &music]);
        run(&["-f", "lavfi", "-i", "color=c=white@0.5:s=640x60,format=rgba", "-frames:v", "1", &title.to_string_lossy()]);
        let mut clips: Vec<Clip> = [&a, &b, &pic].iter().map(|f| probe(ff, f).unwrap()).collect();
        assert!(clips[0].has_sound && !clips[1].has_sound && clips[2].photo);
        clips[0].speed = 0.25;
        clips[0].end = 1.0;
        clips[0].fade_in = 0.5;
        clips[0].title = "x".into();
        clips[1].crossfade = 1.0;
        clips[1].quarter_turns = 1;
        clips[1].fill = true;
        clips[2].end = 2.0;
        clips[2].mirror = true;
        clips[2].fade_out = 0.5;
        for f in 0..FILTERS.len() {
            clips[2].filter = f;
            let p = Project { clips: clips.clone(), music: music.clone(), width: 640, height: 360, ..Project::default() };
            let titles = vec![Some(title.clone()), None, None];
            let g = graph(&p, 0, 640, 360, 30, &titles);
            assert!((g.duration - p.duration()).abs() < 0.01);
            assert_eq!(still(ff, &g, 4.5, 640, 360).map(|d| d.len()), Ok(640 * 360 * 4), "filter {f}");
        }
        let p = Project { clips, music, width: 640, height: 360, ..Project::default() };
        // 4 s slowed clip + 3 s silent clip - 1 s overlap + 2 s photo
        assert!((p.duration() - 8.0).abs() < 0.01);
        let out = dir.join("out.mp4");
        let export = Export::start(ff, graph(&p, 0, 640, 360, 30, &[]), "libx264", out.clone()).unwrap();
        while export.result.lock().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(*export.result.lock().unwrap(), Some(Ok(())));
        let made = probe(ff, &out.to_string_lossy()).unwrap();
        assert!(made.has_sound);
        assert!((made.source_len - 8.0).abs() < 0.2, "{}", made.source_len);
    }
}
