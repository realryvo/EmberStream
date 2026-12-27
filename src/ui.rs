use crate::accounts::{Accounts, Platform};
use crate::audio::{self, Audio};
use crate::appaudio;
use crate::update;
use crate::health::{History, Sample, SECONDS};
use crate::config::{AppAudio, AudioChannel, Config, Destination, Kind, Scene, Source};
use crate::output::{Encoder, Endpoint, Health, Stream};
use crate::theme::{self, caption, heading, white, Icon, Light, BLUE, DIM, GREEN, RED, TEXT, YELLOW};
use crate::video::{self, Video};
use crate::{ffmpeg, win};
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Sense, Stroke, StrokeKind, ViewportCommand};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Endpoints that are ready to stream to, and anything worth telling the user.
type Prepared = (Vec<Endpoint>, Vec<String>);

#[path = "editor.rs"]
mod editor;
#[path = "setup.rs"]
mod setup;
use setup::Phase;

#[derive(Clone, Copy)]
enum Drag {
    Move,
    Resize,
}

pub struct App {
    config: Arc<Mutex<Config>>,
    video: Video,
    audio: Audio,
    ffmpeg: Option<PathBuf>,
    download: Option<Receiver<Result<PathBuf, String>>>,
    cameras: Arc<Mutex<Vec<String>>>,
    stream: Option<Stream>,
    record: Option<Encoder>,
    record_file: String,
    accounts: Accounts,
    preparing: Option<Receiver<Prepared>>,
    applied: Option<Receiver<String>>,
    tab: usize,
    /// Dock page: 0 sources, 1 audio, 2 add. `slide` eases towards it.
    dock: usize,
    phase: Phase,
    launched: Instant,
    step: usize,
    step_since: Instant,
    music: Option<crate::music::Music>,
    restart_setup: bool,
    slide: f32,
    thumbs: HashMap<u64, egui::TextureHandle>,
    windows: Vec<String>,
    apps: Vec<String>,
    detecting: Option<Receiver<&'static str>>,
    detected: Option<&'static str>,
    history: History,
    show_health: bool,
    editor: Option<editor::Editor>,
    updater: update::Updater,
    /// True on the first start after installing an update.
    just_updated: bool,
    /// Set once an install has been asked for; the next frames draw the notice first.
    installing: Option<u32>,
    category_query: String,
    frames_drawn: u32,
    selected: Option<u64>,
    texture: Option<egui::TextureHandle>,
    drag: Option<(Drag, egui::Pos2, Source)>,
    show_settings: bool,
    message: Option<(String, Color32, Instant)>,
    saved: String,
    last_save: Instant,
}

fn timecode(t: Instant) -> String {
    let s = t.elapsed().as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}



impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let mut c = Config::load();
        // First launch: show the primary screen straight away.
        if !crate::config::data_dir().join("config.json").exists() {
            if let Some(m) = win::monitors().iter().find(|m| m.x == 0 && m.y == 0) {
                c.scenes[0].sources.push(Source {
                    id: c.next_id,
                    name: "Screen".into(),
                    kind: Kind::Display { x: m.x, y: m.y, w: m.w, h: m.h },
                    x: 0, y: 0, w: c.width, h: c.height, visible: true, opacity: 1.0, volume: 1.0, muted: false,
                });
                c.next_id += 1;
            }
        }
        let found = ffmpeg::locate(&c.ffmpeg_path);
        let config = Arc::new(Mutex::new(c));
        let video = video::start(config.clone());
        let audio = audio::start(config.clone());
        let mut app = Self {
            config, video, audio,
            ffmpeg: None,
            download: None,
            cameras: Arc::default(),
            stream: None,
            record: None,
            record_file: String::new(),
            accounts: Accounts::load(),
            preparing: None,
            applied: None,
            tab: 0,
            dock: 0,
            phase: Phase::Loading,
            launched: Instant::now(),
            step: 0,
            step_since: Instant::now(),
            music: None,
            restart_setup: false,
            slide: 0.0,
            thumbs: HashMap::new(),
            windows: vec![],
            apps: vec![],
            detecting: None,
            detected: None,
            history: History::default(),
            show_health: false,
            editor: None,
            updater: update::start(),
            just_updated: std::env::args().any(|a| a == "--updated"),
            installing: None,
            category_query: String::new(),
            frames_drawn: 0,
            selected: None,
            texture: None,
            drag: None,
            show_settings: false,
            message: None,
            saved: String::new(),
            last_save: Instant::now(),
        };
        app.set_ffmpeg(found);
        app
    }

    fn set_ffmpeg(&mut self, path: Option<PathBuf>) {
        self.video.lock().unwrap().ffmpeg = path.clone();
        self.ffmpeg = path;
        // Find out which encoder this PC can use, without blocking the window.
        self.detected = None;
        self.detecting = self.ffmpeg.clone().map(|path| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(ffmpeg::detect_encoder(&path)));
            rx
        });
        self.refresh_cameras();
    }

    fn refresh_cameras(&self) {
        if let Some(p) = self.ffmpeg.clone() {
            let list = self.cameras.clone();
            std::thread::spawn(move || {
                let found = ffmpeg::cameras(&p);
                *list.lock().unwrap() = found;
            });
        }
    }

    fn say(&mut self, text: impl Into<String>, color: Color32) {
        self.message = Some((text.into(), color, Instant::now()));
    }

    /// Turn the switched-on destinations into server + key, using accounts where connected.
    fn prepare(&mut self, c: &Config) {
        if self.ffmpeg.is_none() {
            return self.say("Install FFmpeg first (button in the toolbar).", RED);
        }
        let twitch = self.accounts.name(Platform::Twitch).is_some();
        let youtube = self.accounts.name(Platform::YouTube).is_some();
        let mut problems = vec![];
        for (name, d, signed_in) in [("Twitch", &c.twitch, twitch), ("YouTube", &c.youtube, youtube), ("Kick", &c.kick, false), ("Custom", &c.custom, false)] {
            if d.enabled && !signed_in && (d.server.trim().is_empty() || (d.key.trim().is_empty() && name != "Custom")) {
                problems.push(name);
            }
        }
        if !problems.is_empty() {
            self.tab = 2;
            return self.say(format!("Sign in or add a stream key for: {}", problems.join(", ")), YELLOW);
        }
        if ![&c.twitch, &c.youtube, &c.kick, &c.custom].iter().any(|d| d.enabled) {
            self.tab = 2;
            return self.say("Turn on at least one destination.", YELLOW);
        }
        let (tx, rx) = channel();
        let (accounts, c) = (self.accounts.clone(), c.clone());
        std::thread::spawn(move || {
            let mut ready = vec![];
            let mut notes = vec![];
            let manual = |name, d: &Destination| Endpoint { name, server: d.server.trim().into(), key: d.key.trim().into() };
            if c.twitch.enabled {
                if twitch {
                    match accounts.prepare_twitch(&c) {
                        Ok((key, warning)) => {
                            ready.push(Endpoint { name: "Twitch", server: c.twitch.server.clone(), key });
                            notes.extend(warning);
                        }
                        Err(e) => notes.push(format!("Twitch: {e}")),
                    }
                } else {
                    ready.push(manual("Twitch", &c.twitch));
                }
            }
            if c.youtube.enabled {
                if youtube {
                    match accounts.prepare_youtube(&c) {
                        Ok((server, key)) => ready.push(Endpoint { name: "YouTube", server, key }),
                        Err(e) => notes.push(format!("YouTube: {e}")),
                    }
                } else {
                    ready.push(manual("YouTube", &c.youtube));
                }
            }
            if c.kick.enabled {
                ready.push(manual("Kick", &c.kick));
            }
            if c.custom.enabled {
                ready.push(manual("Custom", &c.custom));
            }
            let _ = tx.send((ready, notes));
        });
        self.preparing = Some(rx);
    }

    fn toggle_stream(&mut self, c: &Config) {
        if let Some(s) = &mut self.stream {
            s.encoder.request_stop();
        } else if self.preparing.take().is_some() {
            self.say("Cancelled.", DIM);
        } else {
            self.prepare(c);
        }
    }

    fn toggle_record(&mut self, c: &Config) {
        if let Some(o) = &mut self.record {
            o.request_stop();
            return;
        }
        let Some(path) = self.ffmpeg.clone() else { return self.say("Install FFmpeg first (button in the toolbar).", RED) };
        if let Err(e) = std::fs::create_dir_all(&c.record_dir) {
            return self.say(format!("Cannot use recording folder: {e}"), RED);
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let file = format!("{}\\EmberStream_{secs}.mkv", c.record_dir.trim_end_matches('\\'));
        match Encoder::record(&path, c, &file, self.video.clone(), &self.audio) {
            Ok(o) => {
                self.record = Some(o);
                self.record_file = file;
            }
            Err(e) => self.say(e, RED),
        }
    }

    fn poll(&mut self, c: &Config) {
        if let Some(rx) = &self.download {
            if let Ok(result) = rx.try_recv() {
                self.download = None;
                match result {
                    Ok(p) => {
                        self.set_ffmpeg(Some(p));
                        self.say("FFmpeg installed. You're ready.", GREEN);
                    }
                    Err(e) => self.say(format!("Download failed: {e}"), RED),
                }
            }
        }
        if let Some((endpoints, notes)) = self.preparing.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.preparing = None;
            if let (false, Some(path)) = (endpoints.is_empty(), self.ffmpeg.clone()) {
                match Stream::start(&path, c, endpoints, self.video.clone(), &self.audio) {
                    Ok(s) => {
                        self.stream = Some(s);
                        if notes.is_empty() {
                            self.say("Connecting…", GREEN);
                        }
                    }
                    Err(e) => self.say(e, RED),
                }
            }
            if !notes.is_empty() {
                self.say(notes.join(" · "), YELLOW);
            }
        }
        if let Some(text) = self.applied.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.applied = None;
            self.say(text, GREEN);
        }
        if let Some(result) = self.stream.as_mut().and_then(Stream::poll) {
            self.stream = None;
            self.accounts.state.lock().unwrap().broadcast = None;
            match result {
                Ok(()) => self.say("Stream ended.", DIM),
                Err(e) => self.say(format!("Stream failed. {e}"), RED),
            }
        }
        if let Some(result) = self.record.as_mut().and_then(Encoder::poll) {
            self.record = None;
            match result {
                Ok(()) => self.say(format!("Saved {}", self.record_file), GREEN),
                Err(e) => self.say(format!("Recording failed. {e}"), RED),
            }
        }
    }

    /// Write settings to disk, at most once a second and only when they changed.
    fn save(&mut self, c: &Config) {
        if self.last_save.elapsed() > Duration::from_secs(1) {
            let text = serde_json::to_string(c).unwrap_or_default();
            if text != self.saved {
                c.save();
                self.saved = text;
            }
            self.last_save = Instant::now();
        }
    }

    fn install_ffmpeg(&mut self) {
        let (tx, rx) = channel();
        std::thread::spawn(move || tx.send(ffmpeg::download()));
        self.download = Some(rx);
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.video.lock().unwrap().preview.take() {
            let img = egui::ColorImage::from_rgba_unmultiplied([p.w as usize, p.h as usize], &p.data);
            match &mut self.texture {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR)),
            }
        }
    }

    fn toolbar(&mut self, ctx: &egui::Context, c: &mut Config) {
        egui::TopBottomPanel::top("top")
            .show_separator_line(false)
            .frame(theme::glass().corner_radius(24).inner_margin(egui::Margin::symmetric(14, 7)).outer_margin(egui::Margin { left: 10, right: 10, top: 10, bottom: 5 }))
            .show(ctx, |ui| {
                // Dragging empty toolbar space moves the window.
                let bar = ui.max_rect().with_max_y(ui.max_rect().top() + 34.0);
                let drag = ui.interact(bar, ui.id().with("titlebar"), Sense::click_and_drag());
                if drag.drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(34.0);
                    match theme::traffic_lights(ui) {
                        Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                        Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                        Some(Light::Zoom) => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                        None => {}
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("EmberStream").size(16.0).strong());
                    let idle = self.stream.is_none() && self.record.is_none() && self.preparing.is_none();
                    if ui.add_enabled(idle, egui::Button::new("Home")).on_disabled_hover_text("Stop streaming and recording first").clicked() {
                        self.phase = Phase::Choose;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (icon, label, fill) = match (&self.stream, &self.preparing) {
                            (Some(s), _) if s.encoder.is_stopping() => (Icon::None, "Stopping…".into(), RED),
                            (Some(s), _) => (Icon::Stop, format!("End  {}", timecode(s.encoder.started)), RED),
                            (None, Some(_)) => (Icon::None, "Preparing…".into(), BLUE),
                            (None, None) => (Icon::Play, "Go Live".into(), BLUE),
                        };
                        if theme::capsule(ui, icon, &label, fill, 140.0).clicked() {
                            self.toggle_stream(c);
                        }
                        let (icon, label) = match &self.record {
                            Some(o) if o.is_stopping() => (Icon::None, "Saving…".into()),
                            Some(o) => (Icon::Stop, format!("{}", timecode(o.started))),
                            None => (Icon::Record, "Record".into()),
                        };
                        let fill = if self.record.is_some() { RED.gamma_multiply(0.6) } else { white(22) };
                        if theme::capsule(ui, icon, &label, fill, 118.0).clicked() {
                            self.toggle_record(c);
                        }
                        if theme::capsule(ui, Icon::None, "Settings", white(22), 92.0).clicked() {
                            self.show_settings = !self.show_settings;
                        }
                        let update = self.updater.lock().unwrap().clone();
                        if let update::State::Ready { version, .. } = update {
                            let busy = self.stream.is_some() || self.record.is_some() || self.preparing.is_some();
                            let fill = if busy { white(22) } else { GREEN.gamma_multiply(0.7) };
                            let hint = if busy {
                                format!("Version {version} is ready. Stop streaming and recording first.")
                            } else {
                                format!("Install version {version} and restart")
                            };
                            if theme::capsule(ui, Icon::None, "Update ready", fill, 124.0).on_hover_text(hint).clicked() && !busy {
                                self.installing = Some(3);
                                self.phase = Phase::Loading;
                                self.launched = Instant::now();
                                setup::set_window(ctx, vec2(340.0, 420.0), vec2(340.0, 420.0));
                            }
                        }
                        if self.download.is_some() {
                            ui.spinner();
                            ui.label(RichText::new("Downloading FFmpeg…").color(DIM));
                        } else if self.ffmpeg.is_none() && theme::capsule(ui, Icon::None, "Install FFmpeg", Color32::from_rgb(200, 130, 0), 140.0).clicked() {
                            self.install_ffmpeg();
                        }
                    });
                });
            });
    }

    /// Swap in the downloaded update and restart. Waits a few frames so the screen says so.
    fn finish_install(&mut self, ctx: &egui::Context, c: &Config) {
        let Some(frames) = self.installing else { return };
        ctx.request_repaint();
        if frames > 0 {
            self.installing = Some(frames - 1);
            return;
        }
        self.installing = None;
        let update::State::Ready { file, .. } = self.updater.lock().unwrap().clone() else { return };
        // Settings must be on disk before the new copy reads them.
        self.last_save = Instant::now() - Duration::from_secs(2);
        self.save(c);
        match update::install(&file) {
            Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
            Err(e) => {
                *self.updater.lock().unwrap() = update::State::Idle;
                self.say(format!("Update failed: {e}"), RED);
            }
        }
    }

    fn sample_health(&mut self) {
        let encoder = self.stream.as_ref().map(|s| &s.encoder).or(self.record.as_ref());
        let Some(encoder) = encoder else { return self.history.stop() };
        let mut late = encoder.stats.late.load(Ordering::Relaxed);
        // Streaming and recording use separate encoders: count the worse one.
        if let Some(r) = &self.record {
            late = late.max(r.stats.late.load(Ordering::Relaxed));
        }
        let (bytes, backlog) = self.stream.as_ref().map(|s| s.upload()).unwrap_or((0, 0.0));
        self.history.update(late, bytes, backlog);
    }

    fn health_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_health;
        egui::Window::new("Stream health").open(&mut open).collapsible(false).resizable(false)
            .frame(theme::glass().fill(Color32::from_rgb(36, 36, 50)).inner_margin(egui::Margin::same(18)))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -36.0])
            .show(ctx, |ui| {
                let size = vec2(SECONDS as f32 * 5.0, 56.0);
                let last = self.history.samples.back().copied().unwrap_or_default();
                let graph = |ui: &mut egui::Ui, title: String, value: fn(&Sample) -> f32, floor: f32| {
                    ui.label(RichText::new(title).size(12.0));
                    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                    bars(ui, r, &self.history, value, floor);
                };
                graph(ui, format!("Late frames: {} now, {} total", last.late, self.history.total_late), |s| s.late as f32, 10.0);
                graph(ui, format!("Bitrate: {:.0} kbps", last.kbps), |s| s.kbps, 1000.0);
                graph(ui, format!("Upload queue: {:.0}% full", last.backlog * 100.0), |s| s.backlog * 100.0, 100.0);
                ui.label(RichText::new("Last 60 seconds").size(11.0).color(DIM));
            });
        self.show_health = open;
    }

    fn status_bar(&mut self, ctx: &egui::Context, c: &Config) {
        egui::TopBottomPanel::bottom("status")
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 18, top: 0, bottom: 8 }))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot = |ui: &mut egui::Ui, color: Color32, text: String| {
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, color);
                        ui.label(RichText::new(text).size(12.0))
                    };
                    match &self.stream {
                        Some(s) => {
                            for (name, health) in s.health() {
                                let (color, state, detail) = match health {
                                    Health::Connecting => (YELLOW, "connecting", String::new()),
                                    Health::Live => (GREEN, "sending", String::new()),
                                    Health::Retrying(e) => (YELLOW, "reconnecting", e),
                                    Health::Failed(e) => (RED, "failed", e),
                                };
                                let label = dot(ui, color, format!("{name} {state}"));
                                if !detail.is_empty() {
                                    label.on_hover_text(detail);
                                }
                            }
                        }
                        None => {
                            dot(ui, white(60), "Offline".into());
                        }
                    }
                    if self.stream.is_some() || self.record.is_some() {
                        ui.separator();
                        let (r, response) = ui.allocate_exact_size(vec2(SECONDS as f32 * 2.0, 16.0), Sense::click());
                        bars(ui, r, &self.history, |s| s.late as f32, 10.0);
                        if response.on_hover_text("Late frames, last minute. Click for stream health.").clicked() {
                            self.show_health = !self.show_health;
                        }
                        let (text, color) = match self.history.problem() {
                            Some(p) => (p, YELLOW),
                            None => ("Healthy", GREEN),
                        };
                        if ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).sense(Sense::click())).clicked() {
                            self.show_health = !self.show_health;
                        }
                    }
                    ui.separator();
                    ui.label(RichText::new(format!("{}×{} · {} fps", c.width, c.height, c.fps)).size(12.0).color(DIM));
                    if let Some((text, color, at)) = &self.message {
                        if at.elapsed() < Duration::from_secs(25) {
                            ui.separator();
                            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(*color)).truncate()).on_hover_text(text);
                        }
                    }
                });
            });
    }

    fn scenes_panel(&mut self, ctx: &egui::Context, c: &mut Config) {
        egui::SidePanel::left("scenes")
            .exact_width(196.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 10, right: 5, top: 5, bottom: 8 }))
            .show(ctx, |ui| panel(ui, |ui| {
                heading(ui, "Scenes");
                for i in 0..c.scenes.len() {
                    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                    let on = i == c.active;
                    if on || response.hovered() {
                        ui.painter().rect_filled(rect, 10, if on { BLUE } else { white(18) });
                    }
                    let font = egui::FontId::proportional(14.0);
                    let name: String = c.scenes[i].name.chars().take(18).collect();
                    ui.painter().text(rect.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, name, font.clone(), TEXT);
                    if i < 9 {
                        let color = if on { white(170) } else { DIM };
                        ui.painter().text(rect.right_center() - vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, (i + 1).to_string(), font, color);
                    }
                    if response.clicked() {
                        c.active = i;
                        self.selected = None;
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("+ New").clicked() {
                        c.scenes.push(Scene { name: format!("Scene {}", c.scenes.len() + 1), sources: vec![] });
                        c.active = c.scenes.len() - 1;
                    }
                    if ui.add_enabled(c.scenes.len() > 1, egui::Button::new("Delete")).clicked() {
                        c.scenes.remove(c.active);
                        c.active = c.active.min(c.scenes.len() - 1);
                    }
                });
                ui.add_space(8.0);
                heading(ui, "Scene name");
                let active = c.active;
                ui.add(egui::TextEdit::singleline(&mut c.scenes[active].name).desired_width(f32::INFINITY));
            }));
    }

    fn add_source(&mut self, c: &mut Config, name: String, kind: Kind) {
        let (cw, ch) = (c.width, c.height);
        let (w, h) = match kind {
            Kind::Display { .. } | Kind::Window { .. } | Kind::Video { .. } => (cw, ch),
            Kind::Webcam { .. } | Kind::Image { .. } => (cw / 4, ch / 4),
            Kind::Text { .. } => (cw / 2, ch / 8),
            Kind::Color { .. } => (cw / 3, ch / 6),
        };
        let id = c.next_id;
        c.next_id += 1;
        let (x, y) = (((cw - w) / 2) as i32, ((ch - h) / 2) as i32);
        let active = c.active;
        c.scenes[active].sources.push(Source { id, name, kind, x, y, w, h, visible: true, opacity: 1.0, volume: 1.0, muted: false });
        self.selected = Some(id);
        self.tab = 0;
        self.dock = 0;
    }

    /// One live card per source, front-most first.
    fn source_cards(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let errors = {
            let mut v = self.video.lock().unwrap();
            for (id, t) in v.thumbs.drain() {
                let img = egui::ColorImage::from_rgba_unmultiplied([t.w as usize, t.h as usize], &t.data);
                match self.thumbs.get_mut(&id) {
                    Some(h) => h.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        let h = ui.ctx().load_texture(format!("source{id}"), img, egui::TextureOptions::LINEAR);
                        self.thumbs.insert(id, h);
                    }
                }
            }
            v.errors.clone()
        };
        let active = c.active;
        egui::ScrollArea::horizontal().id_salt("cards").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                for s in c.scenes[active].sources.iter_mut().rev() {
                    let (rect, response) = ui.allocate_exact_size(vec2(CARD_W, CARD_H), Sense::click());
                    let selected = self.selected == Some(s.id);
                    let picture = Rect::from_min_size(rect.min + vec2(6.0, 6.0), vec2(CARD_W - 12.0, 90.0));
                    let p = ui.painter();
                    let stroke = if selected { Stroke::new(2.0_f32, BLUE) } else { Stroke::new(1.0_f32, white(if response.hovered() { 60 } else { 20 })) };
                    p.rect(rect, 14, white(if response.hovered() { 20 } else { 10 }), stroke, StrokeKind::Inside);
                    p.rect_filled(picture, 9, Color32::from_black_alpha(170));
                    match self.thumbs.get(&s.id).filter(|_| s.visible) {
                        Some(t) => {
                            let size = t.size_vec2();
                            let fit = (picture.width() / size.x).min(picture.height() / size.y);
                            let area = Rect::from_center_size(picture.center(), size * fit);
                            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                            p.add(egui::epaint::RectShape::filled(area, 7, Color32::WHITE).with_texture(t.id(), uv));
                        }
                        None => {
                            let text = if !s.visible { "Hidden" } else if errors.contains_key(&s.id) { "No signal" } else { "Starting…" };
                            p.text(picture.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), DIM);
                        }
                    }
                    let name: String = s.name.chars().take(14).collect();
                    let label = pos2(rect.left() + 10.0, rect.bottom() - 16.0);
                    p.text(label, egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(12.5), TEXT);
                    if let Some(e) = errors.get(&s.id) {
                        p.circle_filled(picture.right_top() + vec2(-9.0, 9.0), 5.0, YELLOW);
                        response.clone().on_hover_text(e);
                    }
                    let switch = Rect::from_min_size(pos2(rect.right() - 46.0, rect.bottom() - 27.0), vec2(38.0, 22.0));
                    let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(switch).id_salt(("show", s.id)));
                    theme::toggle(&mut corner, &mut s.visible).on_hover_text("Show / hide");
                    if response.clicked() {
                        self.selected = Some(s.id);
                        self.tab = 0;
                    }
                }
                if add_card(ui, "+", "Add source") {
                    self.open_add();
                }
            });
        });
    }

    fn open_add(&mut self) {
        self.dock = 2;
        self.windows = win::windows();
        self.apps = appaudio::list();
        self.refresh_cameras();
    }

    /// Everything that can be added, as cards.
    fn add_cards(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let mut new: Option<(String, Kind)> = None;
        egui::ScrollArea::horizontal().id_salt("add").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, m) in win::monitors().iter().enumerate() {
                    if add_card(ui, "Screen", &format!("Display {} · {}×{}", i + 1, m.w, m.h)) {
                        new = Some((format!("Display {}", i + 1), Kind::Display { x: m.x, y: m.y, w: m.w, h: m.h }));
                    }
                }
                for d in self.cameras.lock().unwrap().clone() {
                    if add_card(ui, "Camera", &d) {
                        new = Some((d.clone(), Kind::Webcam { device: d }));
                    }
                }
                for exe in &self.apps {
                    if c.app_audio.iter().any(|a| a.exe.eq_ignore_ascii_case(exe)) {
                        continue;
                    }
                    if add_card(ui, "App audio", app_name(exe)) {
                        let id = c.next_id;
                        c.next_id += 1;
                        c.app_audio.push(AppAudio { id, exe: exe.clone(), volume: 1.0, muted: false });
                        // Show the new channel in the mixer.
                        self.dock = 1;
                    }
                }
                if add_card(ui, "Video file", "MP4, MKV, MOV…") {
                    // On Windows, cancelling the file window adds nothing.
                    let picked = pick_video();
                    if !cfg!(windows) || picked.is_some() {
                        let path = picked.unwrap_or_default();
                        new = Some((file_name(&path), Kind::Video { path, looping: true, take: 0 }));
                    }
                }
                if add_card(ui, "Image", "PNG or JPG") {
                    new = Some(("Image".into(), Kind::Image { path: String::new() }));
                }
                if add_card(ui, "Text", "Title or label") {
                    new = Some(("Text".into(), Kind::Text { text: "Your text".into(), color: [255, 255, 255] }));
                }
                if add_card(ui, "Color", "Solid block") {
                    new = Some(("Color".into(), Kind::Color { color: [255, 106, 61] }));
                }
                for t in &self.windows {
                    if add_card(ui, "Window", t) {
                        new = Some((t.chars().take(24).collect(), Kind::Window { title: t.clone() }));
                    }
                }
            });
        });
        if let Some((name, kind)) = new {
            self.add_source(c, name, kind);
        }
    }

    fn sources_tab(&mut self, ui: &mut egui::Ui, c: &mut Config) {
                let errors = self.video.lock().unwrap().errors.clone();
                let (cw, ch, active) = (c.width, c.height, c.active);
                let sources = &mut c.scenes[active].sources;
                let mut swap = None;
                let Some(i) = sources.iter().position(|s| Some(s.id) == self.selected) else {
                    ui.label(RichText::new("Pick a source card below to edit it.\nDrag it in the preview to move it;\ndrag the blue corner to resize.").color(DIM));
                    return;
                };
                let mut delete = false;
                ui.add_space(4.0);
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().slider_width = 130.0;
                    let count = sources.len();
                    let s = &mut sources[i];
                    ui.text_edit_singleline(&mut s.name);
                    if let Some(e) = errors.get(&s.id) {
                        ui.label(RichText::new(e).color(YELLOW).size(11.0));
                    }
                    match &mut s.kind {
                        Kind::Text { text, color } => {
                            ui.text_edit_singleline(text);
                            ui.horizontal(|ui| {
                                ui.label("Color");
                                ui.color_edit_button_srgb(color);
                            });
                        }
                        Kind::Color { color } => {
                            ui.horizontal(|ui| {
                                ui.label("Color");
                                ui.color_edit_button_srgb(color);
                            });
                        }
                        Kind::Video { path, looping, take } => {
                            ui.label("Video file. Paste the path, browse,\nor drag a file onto the window:");
                            ui.text_edit_singleline(path);
                            ui.horizontal(|ui| {
                                if ui.button("Browse…").clicked() {
                                    if let Some(p) = pick_video() {
                                        *path = p;
                                    }
                                }
                                if ui.button("Restart").clicked() {
                                    *take = take.wrapping_add(1);
                                }
                                ui.checkbox(looping, "Loop");
                            });
                            if let Some(f) = ui.ctx().input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone())) {
                                *path = f.display().to_string();
                            }
                            ui.add(egui::Slider::new(&mut s.volume, 0.0..=2.0).show_value(false).text("Volume"));
                            ui.checkbox(&mut s.muted, "Mute");
                        }
                        Kind::Image { path } => {
                            ui.label("Image file (PNG/JPG). Paste the full path\nor drag a file onto the window:");
                            ui.text_edit_singleline(path);
                            if let Some(f) = ui.ctx().input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone())) {
                                *path = f.display().to_string();
                            }
                        }
                        _ => {}
                    }
                    egui::Grid::new("geo").num_columns(4).show(ui, |ui| {
                        ui.label("X");
                        ui.add(egui::DragValue::new(&mut s.x).range(-3840..=3840));
                        ui.label("Y");
                        ui.add(egui::DragValue::new(&mut s.y).range(-2160..=2160));
                        ui.end_row();
                        ui.label("W");
                        ui.add(egui::DragValue::new(&mut s.w).range(16..=3840).update_while_editing(false));
                        ui.label("H");
                        ui.add(egui::DragValue::new(&mut s.h).range(16..=2160).update_while_editing(false));
                        ui.end_row();
                    });
                    ui.add(egui::Slider::new(&mut s.opacity, 0.0..=1.0).text("Opacity"));
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Fill").clicked() {
                            (s.x, s.y, s.w, s.h) = (0, 0, cw, ch);
                        }
                        if ui.button("Corner").on_hover_text("Small, bottom right (good for a webcam)").clicked() {
                            (s.w, s.h) = (cw / 4, ch / 4);
                            (s.x, s.y) = ((cw - s.w) as i32 - 20, (ch - s.h) as i32 - 20);
                        }
                        if ui.add_enabled(i + 1 < count, egui::Button::new("Forward")).on_hover_text("Bring forward").clicked() {
                            swap = Some((i, i + 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("Back")).on_hover_text("Send backward").clicked() {
                            swap = Some((i, i - 1));
                        }
                        delete = ui.button("Remove").on_hover_text("Remove source").clicked();
                    });
                });
                if let Some((a, b)) = swap {
                    sources.swap(a, b);
                }
                if delete {
                    sources.remove(i);
                    self.selected = None;
                }
    }

    fn details_tab(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let m = &mut c.meta;
        let wide = f32::INFINITY;
        heading(ui, "Title");
        ui.add(egui::TextEdit::singleline(&mut m.title).char_limit(140).desired_width(wide));
        if m.title.chars().count() > 100 {
            caption(ui, "YouTube cuts titles at 100 characters.", YELLOW);
        }
        heading(ui, "Description (YouTube)");
        ui.add(egui::TextEdit::multiline(&mut m.description).char_limit(5000).desired_rows(5).desired_width(wide));
        heading(ui, "Visibility (YouTube)");
        let mut index = ["public", "unlisted", "private"].iter().position(|p| *p == m.privacy).unwrap_or(0);
        theme::segmented(ui, &mut index, &["Public", "Unlisted", "Private"]);
        m.privacy = ["public", "unlisted", "private"][index].into();
        ui.horizontal(|ui| {
            theme::toggle(ui, &mut m.made_for_kids);
            ui.label("Made for kids (YouTube)");
        });
        ui.add_space(6.0);
        heading(ui, "Category (Twitch)");
        if !m.category_name.is_empty() {
            ui.horizontal(|ui| {
                ui.label(&m.category_name);
                if ui.small_button("clear").clicked() {
                    m.category_id.clear();
                    m.category_name.clear();
                }
            });
        }
        let signed_in = self.accounts.name(Platform::Twitch).is_some();
        ui.add_enabled_ui(signed_in, |ui| {
            let mut go = false;
            ui.horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut self.category_query).hint_text("e.g. Roblox").desired_width(190.0));
                go = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                go |= ui.button("Search").clicked();
            });
            if go && !self.category_query.trim().is_empty() {
                self.accounts.search_categories(c, self.category_query.trim().to_owned());
            }
        });
        if !signed_in {
            caption(ui, "Sign in to Twitch to pick a category.", DIM);
        }
        let found = self.accounts.state.lock().unwrap().categories.clone();
        for (id, name) in found {
            if ui.selectable_label(c.meta.category_id == id, &name).clicked() {
                c.meta.category_id = id;
                c.meta.category_name = name;
                self.accounts.state.lock().unwrap().categories.clear();
            }
        }
        heading(ui, "Tags (Twitch, comma separated)");
        ui.add(egui::TextEdit::singleline(&mut c.meta.tags).desired_width(wide));
        ui.add_space(6.0);
        if theme::capsule(ui, Icon::None, "Update details now", BLUE, ui.available_width()).clicked() {
            let (tx, rx) = channel();
            self.accounts.apply_details(c, tx);
            self.applied = Some(rx);
        }
        caption(ui, "Details are also sent automatically when you go live. This button changes them mid-stream.", DIM);
    }

    fn destinations_tab(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let live = self.stream.is_some() || self.preparing.is_some();
        if live {
            caption(ui, "End the stream to change destinations.", YELLOW);
        }
        let on = [&c.twitch, &c.youtube, &c.kick, &c.custom].iter().filter(|d| d.enabled).count() as u32;
        let upload = on as f32 * (c.video_kbps + c.audio_kbps) as f32 / 1000.0;
        caption(ui, &format!("{on} selected · needs about {:.1} Mbps upload", upload * 1.2), DIM);
        ui.add_enabled_ui(!live, |ui| {
            self.account_card(ui, c, Platform::Twitch);
            self.account_card(ui, c, Platform::YouTube);
            for (name, d) in [("Kick", &mut c.kick), ("Custom RTMP", &mut c.custom)] {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        theme::toggle(ui, &mut d.enabled);
                        ui.label(RichText::new(name).strong());
                    });
                    if d.enabled {
                        ui.add(egui::TextEdit::singleline(&mut d.server).hint_text("Server URL from dashboard").desired_width(f32::INFINITY));
                        ui.add(egui::TextEdit::singleline(&mut d.key).hint_text("Stream key").password(true).desired_width(f32::INFINITY));
                    }
                });
            }
        });
    }

    fn account_card(&mut self, ui: &mut egui::Ui, c: &mut Config, p: Platform) {
        let name = self.accounts.name(p);
        let (busy, status, code) = {
            let s = self.accounts.state.lock().unwrap();
            (s.busy[p as usize], s.status[p as usize].clone(), s.twitch_code.clone())
        };
        let (title, brand) = match p {
            Platform::Twitch => ("Twitch", Color32::from_rgb(145, 70, 255)),
            Platform::YouTube => ("YouTube", Color32::from_rgb(230, 33, 23)),
        };
        let snapshot = c.clone();
        let d = match p {
            Platform::Twitch => &mut c.twitch,
            Platform::YouTube => &mut c.youtube,
        };
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::toggle(ui, &mut d.enabled);
                ui.label(RichText::new(title).strong());
                if let Some(n) = &name {
                    ui.label(RichText::new(n).color(GREEN));
                }
            });
            if name.is_some() {
                if ui.button("Sign out").clicked() {
                    self.accounts.sign_out(p);
                }
            } else if busy {
                if let (Platform::Twitch, Some((code, url))) = (p, &code) {
                    ui.label("Enter this code on Twitch:");
                    ui.label(RichText::new(code).size(24.0).strong().monospace());
                    ui.hyperlink_to("Open the Twitch page", url);
                }
                ui.horizontal(|ui| {
                    ui.spinner();
                    if ui.button("Cancel").clicked() {
                        self.accounts.cancel(p);
                    }
                });
            } else {
                if theme::capsule(ui, Icon::None, &format!("Sign in with {title}"), brand, ui.available_width()).clicked() {
                    let missing = match p {
                        Platform::Twitch => snapshot.twitch_client_id.trim().is_empty(),
                        Platform::YouTube => snapshot.google_client_id.trim().is_empty() || snapshot.google_client_secret.trim().is_empty(),
                    };
                    if missing {
                        self.show_settings = true;
                        self.say("One-time setup: add the app ID in Settings (see README).", YELLOW);
                    } else {
                        self.accounts.sign_in(p, &snapshot);
                    }
                }
                ui.collapsing("or paste a stream key", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.key).hint_text("Stream key").password(true).desired_width(f32::INFINITY));
                });
            }
            if !status.is_empty() {
                caption(ui, &status, YELLOW);
            }
        });
    }

    fn inspector(&mut self, ctx: &egui::Context, c: &mut Config) {
        egui::SidePanel::right("inspector")
            .exact_width(318.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 5, right: 10, top: 5, bottom: 8 }))
            .show(ctx, |ui| panel(ui, |ui| {
                theme::segmented(ui, &mut self.tab, &["Source", "Details", "Stream to"]);
                ui.add_space(4.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                    0 => self.sources_tab(ui, c),
                    1 => self.details_tab(ui, c),
                    _ => self.destinations_tab(ui, c),
                });
            }));
    }

    fn dock(&mut self, ctx: &egui::Context, c: &mut Config) {
        egui::TopBottomPanel::bottom("dock")
            .show_separator_line(false)
            .frame(theme::glass().outer_margin(egui::Margin { left: 5, right: 5, top: 5, bottom: 8 }))
            .show(ctx, |ui| {
                let before = self.dock;
                ui.allocate_ui(vec2(270.0, 30.0), |ui| {
                    ui.set_width(270.0);
                    theme::segmented(ui, &mut self.dock, &["Sources", "Audio", "Add"]);
                });
                if self.dock == 2 && before != 2 {
                    self.open_add();
                }
                // Ease towards the chosen page.
                let dt = ctx.input(|i| i.stable_dt).min(0.05);
                let target = self.dock as f32;
                self.slide += (target - self.slide) * (1.0 - (-dt * 14.0).exp());
                if (target - self.slide).abs() < 0.002 {
                    self.slide = target;
                } else {
                    ctx.request_repaint();
                }
                let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), CARD_H + 8.0), Sense::hover());
                for page in 0..3 {
                    let offset = page as f32 - self.slide;
                    if offset.abs() >= 0.999 {
                        continue;
                    }
                    let place = area.translate(vec2(offset * (area.width() + 30.0), 0.0));
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place).id_salt(("page", page)));
                    child.set_clip_rect(area.intersect(ui.clip_rect()));
                    match page {
                        0 => self.source_cards(&mut child, c),
                        1 => self.mixer(&mut child, c),
                        _ => self.add_cards(&mut child, c),
                    }
                }
            });
    }

    fn mixer(&mut self, ui: &mut egui::Ui, c: &mut Config) {
            egui::ScrollArea::vertical().id_salt("mixer").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let (outputs, inputs, levels, errors) = {
                let a = self.audio.lock().unwrap();
                (a.outputs.clone(), a.inputs.clone(), a.levels, a.errors.clone())
            };
            let rows: [(&str, &mut AudioChannel, Vec<String>); 2] = [("Desktop", &mut c.desktop, outputs), ("Mic", &mut c.mic, inputs)];
            for (i, (name, ch, devices)) in rows.into_iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_sized([58.0, 20.0], egui::Label::new(name));
                    if let Some(e) = &errors[i] {
                        ui.label(RichText::new("!").strong().color(YELLOW)).on_hover_text(e);
                    }
                    let shown = match ch.device.as_str() {
                        "" => "Default".to_string(),
                        "off" => "Off".to_string(),
                        d => d.chars().take(20).collect(),
                    };
                    egui::ComboBox::from_id_salt(name).width(140.0).selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut ch.device, String::new(), "Default");
                        ui.selectable_value(&mut ch.device, "off".into(), "Off");
                        for d in devices {
                            ui.selectable_value(&mut ch.device, d.clone(), d);
                        }
                    });
                    let mut heard = !ch.muted;
                    theme::toggle(ui, &mut heard).on_hover_text("Mute / unmute");
                    ch.muted = !heard;
                    ui.spacing_mut().slider_width = 100.0;
                    ui.add(egui::Slider::new(&mut ch.volume, 0.0..=2.0).show_value(false));
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().max(60.0), 9.0), Sense::hover());
                    meter(ui, r, levels[i]);
                });
            }
            ui.horizontal(|ui| {
                ui.add_space(66.0);
                let f = &mut c.mic_filter;
                theme::toggle(ui, &mut f.suppress);
                ui.label(RichText::new("Noise suppression").size(12.0));
                ui.add_space(14.0);
                theme::toggle(ui, &mut f.gate);
                ui.label(RichText::new("Noise gate").size(12.0));
                if f.gate {
                    ui.add(egui::Slider::new(&mut f.gate_db, -70.0..=-20.0).suffix(" dB").fixed_decimals(0))
                        .on_hover_text("Quieter than this is silenced. Raise it until typing stops getting through.");
                }
            });
            self.app_rows(ui, c);
            });
    }

    fn app_rows(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        let live = self.audio.lock().unwrap().apps.clone();
        let mut remove = None;
        for (i, app) in c.app_audio.iter_mut().enumerate() {
            let (level, status) = live.get(&app.id).cloned().unwrap_or_default();
            ui.horizontal(|ui| {
                let name: String = app_name(&app.exe).chars().take(8).collect();
                ui.add_sized([58.0, 20.0], egui::Label::new(name).truncate()).on_hover_text(&app.exe);
                let (state, color) = match status.as_str() {
                    "" => ("App audio", DIM),
                    s => (s, YELLOW),
                };
                ui.add_sized([151.0, 20.0], egui::Label::new(RichText::new(state).size(12.0).color(color)).truncate()).on_hover_text(state);
                let mut heard = !app.muted;
                theme::toggle(ui, &mut heard).on_hover_text("Mute / unmute");
                app.muted = !heard;
                ui.spacing_mut().slider_width = 100.0;
                ui.add(egui::Slider::new(&mut app.volume, 0.0..=2.0).show_value(false));
                let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 80.0).max(40.0), 9.0), Sense::hover());
                meter(ui, r, level);
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            c.app_audio.remove(i);
        }
        let active = c.active;
        if c.scenes[active].sources.iter().any(|s| s.visible && matches!(s.kind, Kind::Video { .. })) {
            ui.horizontal(|ui| {
                ui.add_space(66.0);
                theme::toggle(ui, &mut c.monitor_video);
                ui.label(RichText::new("Hear videos on my speakers").size(12.0));
            });
        }
        for s in c.scenes[active].sources.iter_mut().filter(|s| s.visible && matches!(s.kind, Kind::Video { .. })) {
            let level = live.get(&s.id).map_or(0.0, |l| l.0);
            ui.horizontal(|ui| {
                let name: String = s.name.chars().take(8).collect();
                ui.add_sized([58.0, 20.0], egui::Label::new(name).truncate()).on_hover_text(&s.name);
                ui.add_sized([151.0, 20.0], egui::Label::new(RichText::new("Video file").size(12.0).color(DIM)));
                let mut heard = !s.muted;
                theme::toggle(ui, &mut heard).on_hover_text("Mute / unmute");
                s.muted = !heard;
                ui.spacing_mut().slider_width = 100.0;
                ui.add(egui::Slider::new(&mut s.volume, 0.0..=2.0).show_value(false));
                let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 80.0).max(40.0), 9.0), Sense::hover());
                meter(ui, r, level);
            });
        }
        ui.horizontal(|ui| {
            if matches!(self.phase, setup::Phase::Main) && ui.button("+ App audio").clicked() {
                self.open_add();
            }
            // Desktop audio already contains every app, so it would be heard twice.
            if !c.app_audio.is_empty() && !c.desktop.muted && c.desktop.device != "off" {
                if ui.button("Mute desktop").clicked() {
                    c.desktop.muted = true;
                }
                ui.label(RichText::new("Desktop already includes these apps, so they play twice.").size(11.5).color(YELLOW));
            }
        });
    }

    fn preview(&mut self, ctx: &egui::Context, c: &mut Config) {
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 8))).show(ctx, |ui| {
            self.update_preview(ui.ctx());
            let avail = ui.available_rect_before_wrap();
            let scale = (avail.width() / c.width as f32).min(avail.height() / c.height as f32);
            let rect = Rect::from_center_size(avail.center(), vec2(c.width as f32, c.height as f32) * scale);
            let response = ui.allocate_rect(rect, Sense::click_and_drag());
            let painter = ui.painter_at(avail);
            painter.rect_filled(rect, 14, Color32::BLACK);
            if let Some(t) = &self.texture {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.add(egui::epaint::RectShape::filled(rect, 14, Color32::WHITE).with_texture(t.id(), uv));
            }
            let border = if self.stream.is_some() { RED } else { white(40) };
            let width = if self.stream.is_some() { 2.5_f32 } else { 1.0 };
            painter.rect_stroke(rect, 14, Stroke::new(width, border), StrokeKind::Outside);

            let active = c.active;
            let sources = &mut c.scenes[active].sources;
            if sources.is_empty() {
                painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Empty scene. Click the “Add source” card below.", egui::FontId::proportional(15.0), DIM);
            }
            let to_screen = |s: &Source| Rect::from_min_size(rect.min + vec2(s.x as f32, s.y as f32) * scale, vec2(s.w as f32, s.h as f32) * scale);

            if response.drag_started() || response.clicked() {
                if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos()) {
                    let on_handle = sources
                        .iter()
                        .find(|s| Some(s.id) == self.selected && to_screen(s).right_bottom().distance(p) < 14.0);
                    let hit = on_handle
                        .map(|s| (Drag::Resize, s))
                        .or_else(|| sources.iter().rev().find(|s| s.visible && to_screen(s).contains(p)).map(|s| (Drag::Move, s)));
                    self.selected = hit.map(|(_, s)| s.id);
                    if response.drag_started() {
                        self.drag = hit.map(|(d, s)| (d, p, s.clone()));
                    }
                }
            }
            if let (Some((mode, origin, start)), Some(p)) = (&self.drag, response.interact_pointer_pos()) {
                let delta = (p - *origin) / scale;
                if let Some(s) = sources.iter_mut().find(|s| s.id == start.id) {
                    match mode {
                        Drag::Move => {
                            s.x = start.x + delta.x.round() as i32;
                            s.y = start.y + delta.y.round() as i32;
                            // Snap to the canvas edges.
                            for (pos, size, max) in [(&mut s.x, s.w, c.width), (&mut s.y, s.h, c.height)] {
                                if pos.abs() < 12 {
                                    *pos = 0;
                                }
                                if (*pos + size as i32 - max as i32).abs() < 12 {
                                    *pos = max as i32 - size as i32;
                                }
                            }
                        }
                        Drag::Resize => {
                            let w = (start.w as f32 + delta.x).clamp(16.0, 3840.0);
                            let free = ui.input(|i| i.modifiers.shift);
                            let h = if free { start.h as f32 + delta.y } else { w * start.h as f32 / start.w as f32 };
                            s.w = w.round() as u32;
                            s.h = h.clamp(16.0, 2160.0).round() as u32;
                        }
                    }
                }
            }
            if response.drag_stopped() {
                self.drag = None;
            }
            if let Some(s) = sources.iter().find(|s| Some(s.id) == self.selected) {
                let r = to_screen(s);
                painter.rect_stroke(r, 2, Stroke::new(1.5_f32, BLUE), StrokeKind::Middle);
                painter.circle_filled(r.right_bottom(), 7.0, Color32::WHITE);
                painter.circle_filled(r.right_bottom(), 5.0, BLUE);
            }
        });
    }

    fn settings(&mut self, ctx: &egui::Context, c: &mut Config) {
        let mut open = self.show_settings;
        let busy = self.stream.is_some() || self.record.is_some() || self.preparing.is_some();
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(false).default_width(430.0).frame(theme::glass().fill(Color32::from_rgb(36, 36, 50)).inner_margin(egui::Margin::same(20)))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                heading(ui, "Sign-in setup (one time, see README)");
                egui::Grid::new("apps").num_columns(2).show(ui, |ui| {
                    ui.label("Twitch Client ID");
                    ui.add(egui::TextEdit::singleline(&mut c.twitch_client_id).desired_width(270.0));
                    ui.end_row();
                    ui.label("Google Client ID");
                    ui.add(egui::TextEdit::singleline(&mut c.google_client_id).desired_width(270.0));
                    ui.end_row();
                    ui.label("Google secret");
                    ui.add(egui::TextEdit::singleline(&mut c.google_client_secret).password(true).desired_width(270.0));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.hyperlink_to("Twitch developer console", "https://dev.twitch.tv/console/apps");
                    ui.hyperlink_to("Google Cloud console", "https://console.cloud.google.com/apis/credentials");
                });
                ui.separator();
                heading(ui, if busy { "Video  (stop streaming/recording to change)" } else { "Video" });
                ui.add_enabled_ui(!busy, |ui| {
                    egui::Grid::new("video").num_columns(2).show(ui, |ui| {
                        ui.label("Resolution");
                        let current = format!("{}x{}", c.width, c.height);
                        egui::ComboBox::from_id_salt("res").selected_text(current).show_ui(ui, |ui| {
                            for (w, h) in [(854, 480), (1280, 720), (1600, 900), (1920, 1080)] {
                                if ui.selectable_label(c.width == w, format!("{w}x{h}")).clicked() {
                                    c.resize_canvas(w, h);
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("Frame rate");
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut c.fps, 30, "30");
                            ui.selectable_value(&mut c.fps, 60, "60");
                        });
                        ui.end_row();
                        ui.label("Encoder");
                        let shown = if c.auto_encoder {
                            match self.detected {
                                Some(e) => format!("Auto: {}", encoder_name(e)),
                                None => "Auto: checking…".into(),
                            }
                        } else {
                            encoder_name(&c.encoder).to_string()
                        };
                        egui::ComboBox::from_id_salt("enc").width(210.0).selected_text(shown).show_ui(ui, |ui| {
                            if ui.selectable_label(c.auto_encoder, "Auto (recommended)").clicked() {
                                c.auto_encoder = true;
                            }
                            for v in ["libx264", "h264_nvenc", "h264_amf", "h264_qsv"] {
                                if ui.selectable_label(!c.auto_encoder && c.encoder == v, encoder_name(v)).clicked() {
                                    c.auto_encoder = false;
                                    c.encoder = v.into();
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("Video bitrate");
                        ui.add(egui::Slider::new(&mut c.video_kbps, 1000..=12000).suffix(" kbps"));
                        ui.end_row();
                    });
                });
                ui.add(egui::Slider::new(&mut c.fade_ms, 0..=1000).text("Scene fade (ms)"));
                ui.separator();
                if ui.add_enabled(!busy && self.phase == Phase::Main, egui::Button::new("Run setup again")).clicked() {
                    self.show_settings = false;
                    self.restart_setup = true;
                }
                heading(ui, "Files");
                ui.label("Recording folder");
                ui.add(egui::TextEdit::singleline(&mut c.record_dir).desired_width(400.0));
                ui.label("FFmpeg path (leave empty to find automatically)");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut c.ffmpeg_path).desired_width(330.0));
                    if ui.button("Apply").clicked() {
                        let found = ffmpeg::locate(&c.ffmpeg_path);
                        self.set_ffmpeg(found);
                    }
                });
            });
        self.show_settings = open;
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Work on a copy so the video and audio threads are never blocked by drawing.
        let mut c = self.config.lock().unwrap().clone();
        self.poll(&c);
        if let Some(found) = self.detecting.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.detected = Some(found);
            self.detecting = None;
        }
        // Never change the encoder while something is running.
        if let Some(found) = self.detected.filter(|_| c.auto_encoder && self.stream.is_none() && self.record.is_none()) {
            c.encoder = found.into();
        }
        self.sample_health();
        self.finish_install(ctx, &c);
        // The window exists after a frame or two.
        self.frames_drawn = self.frames_drawn.saturating_add(1);
        if self.frames_drawn == 3 {
            win::round_corners("EmberStream");
        }
        theme::wallpaper(ctx);
        let away = matches!(self.phase, Phase::Choose | Phase::Edit);
        self.video.lock().unwrap().paused = away;
        if away {
            if self.phase == Phase::Choose {
                self.chooser(ctx);
            } else {
                self.edit(ctx, &c);
            }
            // Same as the end of a normal frame.
            resize_edges(ctx);
            self.save(&c);
            *self.config.lock().unwrap() = c;
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        if self.phase != Phase::Main {
            if self.phase == Phase::Loading {
                self.loading(ctx, &c);
            } else {
                self.setup(ctx, &mut c);
                self.settings(ctx, &mut c);
            }
            self.save(&c);
            *self.config.lock().unwrap() = c;
            return;
        }
        resize_edges(ctx);

        if !ctx.wants_keyboard_input() {
            use egui::Key::*;
            for (i, key) in [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9].into_iter().enumerate() {
                if i < c.scenes.len() && ctx.input(|inp| inp.key_pressed(key)) {
                    c.active = i;
                    self.selected = None;
                }
            }
        }

        self.toolbar(ctx, &mut c);
        self.status_bar(ctx, &c);
        self.scenes_panel(ctx, &mut c);
        self.inspector(ctx, &mut c);
        self.dock(ctx, &mut c);
        self.preview(ctx, &mut c);
        self.settings(ctx, &mut c);
        self.health_window(ctx);
        if std::mem::take(&mut self.restart_setup) {
            self.start_setup(ctx);
        }
        self.save(&c);
        *self.config.lock().unwrap() = c;
        ctx.request_repaint_after(Duration::from_millis(33));
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.config.lock().unwrap().save();
        if let Some(s) = &mut self.stream {
            s.finish();
        }
        if let Some(r) = &mut self.record {
            r.finish();
        }
    }
}

/// The window has no system border, so handle resizing from the edges ourselves.
const CARD_W: f32 = 172.0;
const CARD_H: f32 = 128.0;

fn meter(ui: &egui::Ui, r: Rect, level: f32) {
    ui.painter().rect_filled(r, 5, Color32::from_black_alpha(100));
    let level = level.min(1.0).sqrt();
    let color = if level > 0.95 { RED } else if level > 0.8 { YELLOW } else { GREEN };
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * level, r.height())), 5, color);
}

/// One bar per second, newest on the right. `floor` is the smallest full-scale value.
fn bars(ui: &egui::Ui, r: Rect, history: &History, value: fn(&Sample) -> f32, floor: f32) {
    ui.painter().rect_filled(r, 4, Color32::from_black_alpha(100));
    let top = history.samples.iter().map(value).fold(floor, f32::max);
    let step = r.width() / SECONDS as f32;
    let start = SECONDS.saturating_sub(history.samples.len());
    for (i, s) in history.samples.iter().enumerate() {
        let h = (value(s) / top * r.height()).max(2.5);
        let x = r.left() + (start + i) as f32 * step;
        let color = if s.backlog > 0.25 || s.late > 2 { YELLOW } else { GREEN };
        ui.painter().rect_filled(Rect::from_min_max(egui::pos2(x, r.bottom() - h), egui::pos2(x + step - 1.0, r.bottom())), 1, color);
    }
}

fn encoder_name(encoder: &str) -> &str {
    match encoder {
        "libx264" => "x264 (CPU)",
        "h264_nvenc" => "NVIDIA NVENC",
        "h264_amf" => "AMD AMF",
        "h264_qsv" => "Intel QuickSync",
        other => other,
    }
}

#[cfg(windows)]
fn pick_video() -> Option<String> {
    rfd::FileDialog::new()
        .add_filter("Video", &["mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "m4v", "wmv", "gif"])
        .add_filter("All files", &["*"])
        .pick_file()
        .map(|p| p.display().to_string())
}

#[cfg(not(windows))]
fn pick_video() -> Option<String> {
    None
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map_or("Video".into(), |n| n.to_string_lossy().chars().take(24).collect())
}

/// "Spotify.exe" -> "Spotify"
fn app_name(exe: &str) -> &str {
    exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(exe)
}

/// A dock card that adds something.
fn add_card(ui: &mut egui::Ui, title: &str, detail: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(CARD_W, CARD_H), Sense::click());
    let p = ui.painter();
    let fill = white(if response.hovered() { 28 } else { 10 });
    p.rect(rect, 14, fill, Stroke::new(1.0_f32, white(26)), StrokeKind::Inside);
    let big = if title == "+" { 34.0 } else { 17.0 };
    p.text(rect.center() - vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(big), TEXT);
    let detail: String = detail.chars().take(24).collect();
    p.text(rect.center() + vec2(0.0, 24.0), egui::Align2::CENTER_CENTER, detail, egui::FontId::proportional(11.5), DIM);
    response.clicked()
}

/// A full-height glass panel filling the space it is given.
fn panel(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    let size = ui.available_size();
    theme::glass().show(ui, |ui| {
        // 14 px padding and a 1 px border on each side.
        ui.set_width(size.x - 30.0);
        ui.set_height(size.y - 30.0);
        content(ui);
    });
}

fn resize_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, ResizeDirection as D};
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let r = ctx.screen_rect();
    let (l, rt, t, b) = (p.x < r.left() + 6.0, p.x > r.right() - 6.0, p.y < r.top() + 6.0, p.y > r.bottom() - 6.0);
    let (direction, cursor) = match (l, rt, t, b) {
        (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (D::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (D::SouthWest, CursorIcon::ResizeNeSw),
        (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeNwSe),
        (true, ..) => (D::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (D::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (D::North, CursorIcon::ResizeVertical),
        (_, _, _, true) => (D::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}
