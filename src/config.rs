use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Kind {
    Display { x: i32, y: i32, w: u32, h: u32 },
    Window { title: String },
    Webcam { device: String },
    Image { path: String },
    Text { text: String, color: [u8; 3] },
    Color { color: [u8; 3] },
    /// `take` goes up to play the file from the start again.
    Video { path: String, looping: bool, take: u32 },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Source {
    pub id: u64,
    pub name: String,
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub visible: bool,
    pub opacity: f32,
    /// Sound of a video file.
    #[serde(default = "full_volume")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
}

fn full_volume() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Scene {
    pub name: String,
    /// Bottom layer first.
    pub sources: Vec<Source>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AudioChannel {
    /// "" = system default, "off" = disabled.
    pub device: String,
    pub volume: f32,
    pub muted: bool,
}

impl Default for AudioChannel {
    fn default() -> Self {
        Self { device: String::new(), volume: 1.0, muted: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct MicFilter {
    pub suppress: bool,
    pub gate: bool,
    pub gate_db: f32,
}

impl Default for MicFilter {
    fn default() -> Self {
        Self { suppress: true, gate: false, gate_db: -45.0 }
    }
}

/// A mixer channel that captures one application.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppAudio {
    pub id: u64,
    pub exe: String,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Destination {
    pub enabled: bool,
    pub server: String,
    /// Manual stream key, used when no account is connected.
    pub key: String,
}

impl Destination {
    fn new(enabled: bool, server: &str) -> Self {
        Self { enabled, server: server.into(), key: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct StreamMeta {
    pub title: String,
    pub description: String,
    /// "public", "unlisted" or "private" (YouTube).
    pub privacy: String,
    pub made_for_kids: bool,
    pub category_id: String,
    pub category_name: String,
    /// Comma separated (Twitch).
    pub tags: String,
}

impl Default for StreamMeta {
    fn default() -> Self {
        Self {
            title: "My stream".into(),
            description: String::new(),
            privacy: "public".into(),
            made_for_kids: false,
            category_id: String::new(),
            category_name: String::new(),
            tags: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub scenes: Vec<Scene>,
    pub active: usize,
    pub next_id: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub encoder: String,
    pub meta: StreamMeta,
    pub twitch: Destination,
    pub youtube: Destination,
    pub kick: Destination,
    pub custom: Destination,
    pub twitch_client_id: String,
    pub google_client_id: String,
    pub google_client_secret: String,
    // Read from version 0.1 settings files, then dropped.
    #[serde(skip_serializing)]
    service: String,
    #[serde(skip_serializing)]
    server: String,
    #[serde(skip_serializing)]
    stream_key: String,
    pub record_dir: String,
    pub ffmpeg_path: String,
    pub desktop: AudioChannel,
    pub mic: AudioChannel,
    pub fade_ms: u32,
    pub app_audio: Vec<AppAudio>,
    pub auto_encoder: bool,
    /// Play video files on your own speakers too.
    pub monitor_video: bool,
    pub mic_filter: MicFilter,
    pub setup_done: bool,
    /// Where the panels are on the stream screen and in the editor.
    pub stream_layout: Vec<crate::panels::Slot>,
    pub edit_layout: Vec<crate::panels::Slot>,
    pub lock_layout: bool,
    /// The close button keeps the app running by the clock.
    pub close_to_tray: bool,
    pub notifications: bool,
    pub games: crate::game::Settings,
}

impl Default for Config {
    fn default() -> Self {
        let videos = std::env::var("USERPROFILE")
            .map(|p| format!("{p}\\Videos"))
            .unwrap_or_else(|_| ".".into());
        Self {
            scenes: vec![
                Scene { name: "Main".into(), sources: vec![] },
                Scene {
                    name: "Be Right Back".into(),
                    sources: vec![
                        Source { id: 1, name: "Background".into(), kind: Kind::Color { color: [22, 18, 34] }, x: 0, y: 0, w: 1280, h: 720, visible: true, opacity: 1.0, volume: 1.0, muted: false },
                        Source { id: 2, name: "BRB text".into(), kind: Kind::Text { text: "Be right back".into(), color: [255, 255, 255] }, x: 290, y: 310, w: 700, h: 100, visible: true, opacity: 1.0, volume: 1.0, muted: false },
                    ],
                },
            ],
            active: 0,
            next_id: 3,
            width: 1280,
            height: 720,
            fps: 30,
            video_kbps: 4500,
            audio_kbps: 160,
            encoder: "libx264".into(),
            meta: StreamMeta::default(),
            twitch: Destination::new(true, "rtmp://live.twitch.tv/app"),
            youtube: Destination::new(false, "rtmp://a.rtmp.youtube.com/live2"),
            kick: Destination::new(false, ""),
            custom: Destination::new(false, ""),
            twitch_client_id: String::new(),
            google_client_id: String::new(),
            google_client_secret: String::new(),
            service: String::new(),
            server: String::new(),
            stream_key: String::new(),
            record_dir: videos,
            ffmpeg_path: String::new(),
            desktop: AudioChannel::default(),
            mic: AudioChannel::default(),
            fade_ms: 300,
            app_audio: vec![],
            auto_encoder: true,
            monitor_video: true,
            mic_filter: MicFilter::default(),
            setup_done: false,
            stream_layout: vec![],
            edit_layout: vec![],
            lock_layout: false,
            close_to_tray: true,
            notifications: true,
            games: crate::game::Settings::default(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("EmberStream");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

impl Config {
    pub fn load() -> Self {
        let path = data_dir().join("config.json");
        let Ok(text) = std::fs::read_to_string(&path) else { return Self::default() };
        match serde_json::from_str::<Config>(&text) {
            Ok(mut c) => {
                if c.scenes.is_empty() {
                    c.scenes = Self::default().scenes;
                }
                c.active = c.active.min(c.scenes.len() - 1);
                c.migrate();
                c
            }
            Err(_) => {
                // Keep the unreadable file so nothing is silently lost.
                let _ = std::fs::rename(&path, path.with_extension("bad.json"));
                Self::default()
            }
        }
    }

    fn migrate(&mut self) {
        if self.stream_key.is_empty() && self.server.is_empty() {
            return;
        }
        let dest = match self.service.as_str() {
            "Twitch" => &mut self.twitch,
            "YouTube" => &mut self.youtube,
            "Kick" => &mut self.kick,
            "Custom" => &mut self.custom,
            _ => return,
        };
        dest.enabled = !self.stream_key.is_empty();
        dest.key = std::mem::take(&mut self.stream_key);
        if !self.server.is_empty() {
            dest.server = std::mem::take(&mut self.server);
        }
        if self.service != "Twitch" {
            self.twitch.enabled = false;
        }
        self.service.clear();
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let path = data_dir().join("config.json");
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }

    /// Change the canvas size and keep every source in the same relative place.
    pub fn resize_canvas(&mut self, w: u32, h: u32) {
        let (sx, sy) = (w as f32 / self.width as f32, h as f32 / self.height as f32);
        for s in self.scenes.iter_mut().flat_map(|s| s.sources.iter_mut()) {
            s.x = (s.x as f32 * sx).round() as i32;
            s.y = (s.y as f32 * sy).round() as i32;
            s.w = ((s.w as f32 * sx).round() as u32).max(16);
            s.h = ((s.h as f32 * sy).round() as u32).max(16);
        }
        self.width = w;
        self.height = h;
    }
}
