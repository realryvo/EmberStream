//! The start screen and the video editor.
use super::*;
use crate::project::{self, Clip, Export, Player, Project};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

const VIDEO_TYPES: [&str; 14] = ["mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "m4v", "wmv", "gif", "png", "jpg", "jpeg", "bmp"];

struct Still {
    ffmpeg: PathBuf,
    graph: project::Graph,
    at: f64,
    w: u32,
    h: u32,
}

pub struct Editor {
    project: Project,
    /// The last state saved to undo history.
    committed: Project,
    undo: Vec<Project>,
    redo: Vec<Project>,
    selected: usize,
    time: f64,
    zoom: f32,
    player: Option<(Player, f64)>,
    texture: Option<egui::TextureHandle>,
    shown: Option<(Project, u64)>,
    stills: Sender<Still>,
    pictures: Receiver<Result<(u32, u32, Vec<u8>), String>>,
    thumbs: HashMap<String, Option<egui::TextureHandle>>,
    thumb_jobs: (Sender<(String, Option<Vec<u8>>)>, Receiver<(String, Option<Vec<u8>>)>),
    importing: Option<Receiver<Result<Clip, String>>>,
    export: Option<Export>,
    titles: HashMap<String, PathBuf>,
    font: Option<ab_glyph::FontVec>,
    message: String,
    dragging: Option<(usize, i8)>,
}

fn folder() -> PathBuf {
    let dir = crate::config::data_dir().join("editor");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(windows)]
fn pick_files(name: &str, types: &[&str]) -> Vec<String> {
    rfd::FileDialog::new().add_filter(name, types).pick_files().unwrap_or_default().iter().map(|p| p.display().to_string()).collect()
}
#[cfg(windows)]
fn pick_save(name: &str, ext: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter(name, &[ext]).set_file_name(format!("My video.{ext}")).save_file()
}
#[cfg(not(windows))]
fn pick_files(_: &str, _: &[&str]) -> Vec<String> {
    vec![]
}
#[cfg(not(windows))]
fn pick_save(_: &str, ext: &str) -> Option<PathBuf> {
    Some(folder().join(format!("My video.{ext}")))
}

fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}

impl Editor {
    pub fn new(ctx: &egui::Context) -> Self {
        let project: Project = std::fs::read_to_string(folder().join("project.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let (stills, jobs) = channel::<Still>();
        let (results, pictures) = channel();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(mut job) = jobs.recv() {
                // Only the newest request matters while the playhead is being dragged.
                while let Ok(newer) = jobs.try_recv() {
                    job = newer;
                }
                let picture = project::still(&job.ffmpeg, &job.graph, job.at, job.w, job.h).map(|d| (job.w, job.h, d));
                if results.send(picture).is_err() {
                    break;
                }
                repaint.request_repaint();
            }
        });
        Editor {
            committed: project.clone(),
            project,
            undo: vec![],
            redo: vec![],
            selected: 0,
            time: 0.0,
            zoom: 40.0,
            player: None,
            texture: None,
            shown: None,
            stills,
            pictures,
            thumbs: HashMap::new(),
            thumb_jobs: channel(),
            importing: None,
            export: None,
            titles: HashMap::new(),
            font: crate::video::load_font(),
            message: String::new(),
            dragging: None,
        }
    }

    /// Stop playback, for leaving the editor.
    pub fn pause(&mut self) {
        self.player = None;
        self.shown = None;
    }

    fn import(&mut self, ffmpeg: &std::path::Path, files: Vec<String>) {
        if files.is_empty() {
            return;
        }
        let (tx, rx) = channel();
        let ffmpeg = ffmpeg.to_path_buf();
        std::thread::spawn(move || {
            for f in files {
                let _ = tx.send(project::probe(&ffmpeg, &f));
            }
        });
        self.importing = Some(rx);
    }

    /// Pictures of the titles, made with our own text drawing so any path or text works.
    fn title_pictures(&mut self, w: u32, h: u32) -> Vec<Option<PathBuf>> {
        let Editor { project, titles, font, .. } = self;
        project
            .clips
            .iter()
            .map(|clip| {
                let font = font.as_ref()?;
                if clip.title.trim().is_empty() {
                    return None;
                }
                let key = format!("{}|{:?}|{w}x{h}", clip.title, clip.title_color);
                if let Some(path) = titles.get(&key) {
                    return Some(path.clone());
                }
                let f = crate::video::render_text(font, &clip.title, clip.title_color, w, (h / 8).max(16));
                let mut data = f.data.clone();
                // BGRA to RGBA, with a soft dark outline so it reads on any picture.
                for p in data.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
                let shift = (f.h / 40).max(1);
                for y in (shift..f.h).rev() {
                    for x in (shift..f.w).rev() {
                        let to = ((y * f.w + x) * 4) as usize;
                        let from = (((y - shift) * f.w + x - shift) * 4 + 3) as usize;
                        if data[to + 3] == 0 && f.data[from] > 0 {
                            data[to..to + 4].copy_from_slice(&[0, 0, 0, f.data[from] / 4 * 3]);
                        }
                    }
                }
                let path = folder().join(format!("title-{}.png", titles.len()));
                image::save_buffer(&path, &data, f.w, f.h, image::ExtendedColorType::Rgba8).ok()?;
                titles.insert(key, path.clone());
                Some(path)
            })
            .collect()
    }

    fn preview_size(&self) -> (u32, u32) {
        let (w, h) = (self.project.width as f32, self.project.height as f32);
        let k = 640.0 / w.max(h);
        (((w * k) as u32) & !1, ((h * k) as u32) & !1)
    }

    fn graph_here(&mut self) -> (project::Graph, f64, u32, u32) {
        let (w, h) = self.preview_size();
        let titles = self.title_pictures(w, h);
        let first = self.project.clip_at(self.time);
        let into = (self.time - self.project.begins(first)).max(0.0);
        (project::graph(&self.project, first, w, h, 30, &titles), into, w, h)
    }

    fn toggle_play(&mut self, ffmpeg: &std::path::Path) {
        if self.player.take().is_some() {
            self.shown = None;
            return;
        }
        if self.project.clips.is_empty() {
            return;
        }
        if self.time >= self.project.duration() - 0.1 {
            self.time = 0.0;
        }
        let (graph, into, w, h) = self.graph_here();
        match Player::start(ffmpeg, &graph, into, w, h, 30) {
            Ok(p) => self.player = Some((p, self.time)),
            Err(e) => self.message = e,
        }
    }

    fn show_picture(&mut self, ctx: &egui::Context, w: u32, h: u32, data: &[u8]) {
        if data.len() != (w * h * 4) as usize {
            return;
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], data);
        match &mut self.texture {
            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
            None => self.texture = Some(ctx.load_texture("edit", img, egui::TextureOptions::LINEAR)),
        }
    }

    fn update(&mut self, ctx: &egui::Context, ffmpeg: Option<&std::path::Path>) {
        if let Some(rx) = &self.importing {
            loop {
                match rx.try_recv() {
                    Ok(Ok(clip)) => {
                        self.project.clips.push(clip);
                        self.selected = self.project.clips.len() - 1;
                    }
                    Ok(Err(e)) => self.message = e,
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        self.importing = None;
                        break;
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        while let Ok((key, data)) = self.thumb_jobs.1.try_recv() {
            let tex = data.map(|d| ctx.load_texture(&key, egui::ColorImage::from_rgba_unmultiplied([96, 54], &d), egui::TextureOptions::LINEAR));
            self.thumbs.insert(key, tex);
        }
        self.selected = self.selected.min(self.project.clips.len().saturating_sub(1));

        if let Some((player, from)) = &self.player {
            let at = from + player.elapsed(30);
            let frame = player.frame.lock().unwrap().take();
            let done = player.done.load(Ordering::Relaxed);
            self.time = at.min(self.project.duration());
            let (w, h) = self.preview_size();
            if let Some(f) = frame {
                self.show_picture(ctx, w, h, &f);
            }
            if done {
                self.player = None;
                self.shown = None;
            }
            ctx.request_repaint();
        } else {
            self.time = self.time.clamp(0.0, self.project.duration());
            let now = (self.project.clone(), (self.time * 30.0) as u64);
            if let Some(ffmpeg) = ffmpeg.filter(|_| !self.project.clips.is_empty() && self.shown.as_ref() != Some(&now)) {
                self.shown = Some(now);
                let (graph, at, w, h) = self.graph_here();
                let _ = self.stills.send(Still { ffmpeg: ffmpeg.to_path_buf(), graph, at, w, h });
            }
            while let Ok(result) = self.pictures.try_recv() {
                match result {
                    Ok((w, h, data)) => self.show_picture(ctx, w, h, &data),
                    Err(e) => self.message = e,
                }
            }
        }
        if self.project.clips.is_empty() {
            self.texture = None;
        }

        // Remember each finished change for undo, and save it.
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.wants_keyboard_input();
        if !busy && self.project != self.committed {
            self.undo.push(std::mem::replace(&mut self.committed, self.project.clone()));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.save();
        }
    }

    fn save(&self) {
        if let Ok(text) = serde_json::to_string(&self.project) {
            let _ = std::fs::write(folder().join("project.json"), text);
        }
    }

    fn step_history(&mut self, back: bool) {
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some(state) = from.pop() else { return };
        let now = std::mem::replace(&mut self.project, state.clone());
        if back { self.redo.push(now) } else { self.undo.push(now) }
        self.committed = state;
        self.player = None;
        self.save();
    }

    fn delete(&mut self) {
        if self.selected < self.project.clips.len() {
            self.player = None;
            self.project.clips.remove(self.selected);
            self.selected = self.selected.saturating_sub(1);
        }
    }

    fn split(&mut self) {
        match self.project.split(self.time) {
            Some(i) => self.selected = i,
            None => self.message = "Move the playhead inside a clip to split it".into(),
        }
    }

    fn export_now(&mut self, ffmpeg: &std::path::Path, encoder: &str) {
        let Some(mut file) = pick_save("MP4 video", "mp4") else { return };
        file.set_extension("mp4");
        if self.project.clips.iter().any(|c| std::path::Path::new(&c.path) == file) {
            self.message = "Pick a different name: that file is used in the project".into();
            return;
        }
        self.player = None;
        let (w, h, fps) = (self.project.width, self.project.height, self.project.fps);
        let titles = self.title_pictures(w, h);
        let graph = project::graph(&self.project, 0, w, h, fps, &titles);
        match Export::start(ffmpeg, graph, encoder, file) {
            Ok(e) => self.export = Some(e),
            Err(e) => self.message = e,
        }
    }

    /// Draws the whole editor. Returns true when the user asks to go back.
    pub fn show(&mut self, ctx: &egui::Context, ffmpeg: Option<&std::path::Path>, encoder: &str) -> bool {
        self.update(ctx, ffmpeg);
        let mut home = false;
        let typing = ctx.wants_keyboard_input();
        if !typing && self.export.is_none() {
            let key = |k| ctx.input(|i| i.key_pressed(k));
            let ctrl = ctx.input(|i| i.modifiers.command);
            if let Some(f) = ffmpeg.filter(|_| key(egui::Key::Space)) {
                self.toggle_play(f);
            }
            if key(egui::Key::S) && !ctrl {
                self.split();
            }
            if key(egui::Key::Delete) {
                self.delete();
            }
            if ctrl && key(egui::Key::Z) {
                self.step_history(true);
            }
            if ctrl && key(egui::Key::Y) {
                self.step_history(false);
            }
        }
        let dropped: Vec<String> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.as_ref().map(|p| p.display().to_string())).collect());
        if let Some(f) = ffmpeg {
            self.import(f, dropped);
        }

        let edge = |top, bottom| theme::glass().outer_margin(egui::Margin { left: 10, right: 10, top, bottom });
        egui::TopBottomPanel::top("edit-top").show_separator_line(false).frame(edge(10, 5)).show(ctx, |ui| {
            let bar = ui.interact(ui.max_rect(), ui.id().with("titlebar"), Sense::click_and_drag());
            if bar.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            ui.horizontal(|ui| {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                match theme::traffic_lights(ui) {
                    Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                    Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                    Some(Light::Zoom) => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    None => {}
                }
                ui.add_space(8.0);
                home = theme::capsule(ui, Icon::None, "Home", white(22), 72.0).clicked();
                ui.label(RichText::new("Editor").size(16.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ready = !self.project.clips.is_empty() && self.export.is_none();
                    if theme::capsule(ui, Icon::None, "Export", BLUE, 96.0).clicked() && ready {
                        if let Some(f) = ffmpeg {
                            self.export_now(f, encoder);
                        }
                    }
                    if theme::capsule(ui, Icon::None, "Import", white(30), 86.0).clicked() {
                        if let Some(f) = ffmpeg {
                            self.import(f, pick_files("Video and photos", &VIDEO_TYPES));
                        }
                    }
                    if ui.button("New").on_hover_text("Clear the timeline (Undo brings it back)").clicked() {
                        self.player = None;
                        self.project = Project::default();
                        self.time = 0.0;
                    }
                    if ui.button("Open…").clicked() {
                        let file = pick_files("EmberStream project", &["json"]).into_iter().next();
                        match file.and_then(|f| std::fs::read_to_string(f).ok()).map(|t| serde_json::from_str(&t)) {
                            Some(Ok(p)) => self.project = p,
                            Some(Err(_)) => self.message = "That is not a project file".into(),
                            None => {}
                        }
                    }
                    if ui.button("Save as…").clicked() {
                        if let (Some(f), Ok(text)) = (pick_save("EmberStream project", "json"), serde_json::to_string(&self.project)) {
                            self.message = match std::fs::write(f, text) {
                                Ok(()) => "Project saved".into(),
                                Err(e) => e.to_string(),
                            };
                        }
                    }
                    if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).clicked() {
                        self.step_history(false);
                    }
                    if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).clicked() {
                        self.step_history(true);
                    }
                });
            });
        });

        egui::TopBottomPanel::bottom("timeline").show_separator_line(false).frame(edge(5, 10)).show(ctx, |ui| {
            self.timeline(ui, ffmpeg);
        });

        egui::SidePanel::right("edit-side").exact_width(290.0).resizable(false).show_separator_line(false)
            .frame(theme::glass().outer_margin(egui::Margin { left: 5, right: 10, top: 5, bottom: 5 }))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.inspector(ui));
            });

        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::same(10))).show(ctx, |ui| {
            let area = ui.available_rect_before_wrap();
            let (w, h) = (self.project.width as f32, self.project.height as f32);
            let k = (area.width() / w).min(area.height() / h);
            let r = Rect::from_center_size(area.center(), vec2(w * k, h * k));
            ui.painter().rect_filled(r, 8, Color32::BLACK);
            match &self.texture {
                Some(t) => {
                    ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    let text = if ffmpeg.is_none() {
                        "FFmpeg is needed: go Home, then Record / Stream to install it"
                    } else if self.project.clips.is_empty() {
                        "Press Import, or drag videos and photos here"
                    } else {
                        "Loading preview…"
                    };
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(15.0), DIM);
                }
            }
        });
        self.export_window(ctx);
        home
    }

    fn export_window(&mut self, ctx: &egui::Context) {
        let Some(export) = &self.export else { return };
        let done = export.result.lock().unwrap().clone();
        let mut close = false;
        egui::Window::new("Export").collapsible(false).resizable(false)
            .frame(theme::glass().fill(Color32::from_rgb(36, 36, 50)).inner_margin(egui::Margin::same(18)))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                match &done {
                    None => {
                        let p = export.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                        ui.add(egui::ProgressBar::new(p).show_percentage());
                        if ui.button("Cancel").clicked() {
                            export.cancel();
                        }
                    }
                    Some(result) => {
                        match result {
                            Ok(()) => ui.label(RichText::new(format!("Saved to {}", export.file.display())).color(GREEN)),
                            Err(e) => ui.label(RichText::new(format!("Export failed: {e}")).color(YELLOW)),
                        };
                        close = ui.button("Done").clicked();
                    }
                }
            });
        if done.is_none() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if close {
            self.export = None;
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().slider_width = 90.0;
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).size(11.5).color(YELLOW));
        }
        if let Some(clip) = self.project.clips.get_mut(self.selected) {
            theme::heading(ui, "CLIP");
            ui.add(egui::Label::new(RichText::new(clip.name()).strong()).truncate());
            let max = clip.source_len;
            if clip.photo {
                ui.add(egui::Slider::new(&mut clip.end, 0.5..=60.0).text("Seconds"));
            } else {
                let end = clip.end;
                ui.add(egui::Slider::new(&mut clip.start, 0.0..=(end - 0.1).max(0.0)).text("Trim start"));
                let start = clip.start;
                ui.add(egui::Slider::new(&mut clip.end, (start + 0.1).min(max)..=max).text("Trim end"));
                ui.add(egui::Slider::new(&mut clip.speed, 0.25..=4.0).logarithmic(true).text("Speed"));
            }
            if clip.has_sound {
                ui.add(egui::Slider::new(&mut clip.volume, 0.0..=2.0).text("Volume"));
                ui.checkbox(&mut clip.muted, "Mute");
            }
            ui.separator();
            theme::heading(ui, "TRANSITIONS");
            ui.add(egui::Slider::new(&mut clip.crossfade, 0.0..=3.0).text("Crossfade in"));
            ui.add(egui::Slider::new(&mut clip.fade_in, 0.0..=3.0).text("Fade from black"));
            ui.add(egui::Slider::new(&mut clip.fade_out, 0.0..=3.0).text("Fade to black"));
            ui.separator();
            theme::heading(ui, "COLOR");
            egui::ComboBox::from_label("Filter").selected_text(project::FILTERS[clip.filter.min(9)]).show_ui(ui, |ui| {
                for (i, name) in project::FILTERS.iter().enumerate() {
                    ui.selectable_value(&mut clip.filter, i, *name);
                }
            });
            ui.add(egui::Slider::new(&mut clip.brightness, -0.5..=0.5).text("Brightness"));
            ui.add(egui::Slider::new(&mut clip.contrast, 0.5..=1.8).text("Contrast"));
            ui.add(egui::Slider::new(&mut clip.saturation, 0.0..=2.5).text("Saturation"));
            ui.separator();
            theme::heading(ui, "FRAME");
            ui.horizontal(|ui| {
                if ui.button("Rotate").clicked() {
                    clip.quarter_turns = (clip.quarter_turns + 1) % 4;
                }
                ui.checkbox(&mut clip.mirror, "Mirror");
                ui.checkbox(&mut clip.fill, "Fill");
            });
            ui.separator();
            theme::heading(ui, "TITLE");
            ui.text_edit_singleline(&mut clip.title);
            ui.horizontal(|ui| {
                for (i, name) in ["Top", "Middle", "Bottom"].iter().enumerate() {
                    ui.selectable_value(&mut clip.title_at, i as u8, *name);
                }
                ui.color_edit_button_srgb(&mut clip.title_color);
            });
            ui.separator();
        }
        theme::heading(ui, "PROJECT");
        let p = &mut self.project;
        let sizes = [("1080p wide", 1920, 1080), ("720p wide", 1280, 720), ("4K wide", 3840, 2160), ("Vertical 9:16", 1080, 1920), ("Square", 1080, 1080)];
        let current = sizes.iter().find(|s| (s.1, s.2) == (p.width, p.height)).map_or("Custom", |s| s.0);
        egui::ComboBox::from_label("Size").selected_text(current).show_ui(ui, |ui| {
            for (name, w, h) in sizes {
                if ui.selectable_label(current == name, name).clicked() {
                    (p.width, p.height) = (w, h);
                }
            }
        });
        ui.horizontal(|ui| {
            for fps in [24, 30, 60] {
                ui.selectable_value(&mut p.fps, fps, format!("{fps} fps"));
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Add music…").clicked() {
                if let Some(f) = pick_files("Audio", &["mp3", "wav", "m4a", "aac", "ogg", "flac"]).into_iter().next() {
                    p.music = f;
                }
            }
            if !p.music.is_empty() && ui.button("Remove").clicked() {
                p.music.clear();
            }
        });
        ui.label(RichText::new("Or paste an audio file path:").size(11.0).color(DIM));
        ui.text_edit_singleline(&mut p.music);
        if !p.music.is_empty() {
            ui.add(egui::Slider::new(&mut p.music_volume, 0.0..=1.5).text("Music volume"));
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui, ffmpeg: Option<&std::path::Path>) {
        ui.horizontal(|ui| {
            let (icon, label) = if self.player.is_some() { (Icon::Stop, "Pause") } else { (Icon::Play, "Play") };
            if theme::capsule(ui, icon, label, BLUE, 90.0).clicked() {
                if let Some(f) = ffmpeg {
                    self.toggle_play(f);
                }
            }
            ui.label(format!("{} / {}", clock(self.time), clock(self.project.duration())));
            ui.separator();
            if ui.button("Split (S)").clicked() {
                self.split();
            }
            let n = self.project.clips.len();
            if ui.add_enabled(n > 0, egui::Button::new("Duplicate")).clicked() {
                let copy = self.project.clips[self.selected].clone();
                self.project.clips.insert(self.selected + 1, copy);
                self.selected += 1;
            }
            if ui.add_enabled(n > 0, egui::Button::new("Delete")).clicked() {
                self.delete();
            }
            if ui.add_enabled(self.selected > 0, egui::Button::new("Move left")).clicked() {
                self.project.clips.swap(self.selected, self.selected - 1);
                self.selected -= 1;
            }
            if ui.add_enabled(self.selected + 1 < n, egui::Button::new("Move right")).clicked() {
                self.project.clips.swap(self.selected, self.selected + 1);
                self.selected += 1;
            }
            ui.separator();
            ui.label("Zoom");
            ui.add(egui::Slider::new(&mut self.zoom, 4.0..=200.0).logarithmic(true).show_value(false));
        });
        egui::ScrollArea::horizontal().auto_shrink([false, false]).max_height(112.0).drag_to_scroll(false).show(ui, |ui| {
            let zoom = self.zoom;
            let width = (self.project.duration() as f32 * zoom + 200.0).max(ui.available_width());
            let (area, _) = ui.allocate_exact_size(vec2(width, 100.0), Sense::hover());
            let ruler = Rect::from_min_size(area.min, vec2(width, 20.0));
            let seek = ui.interact(ruler, ui.id().with("ruler"), Sense::click_and_drag());
            if let Some(p) = seek.interact_pointer_pos() {
                self.player = None;
                self.time = ((p.x - area.left()) / zoom).max(0.0) as f64;
            }
            let painter = ui.painter().clone();
            let step = [1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0].into_iter().find(|s| s * zoom >= 56.0).unwrap_or(600.0);
            let mut t = 0.0;
            while t * zoom < width {
                let x = area.left() + t * zoom;
                painter.line_segment([pos2(x, area.top() + 12.0), pos2(x, area.top() + 20.0)], Stroke::new(1.0_f32, white(50)));
                painter.text(pos2(x + 2.0, area.top()), egui::Align2::LEFT_TOP, clock(t as f64), egui::FontId::proportional(10.0), DIM);
                t += step;
            }
            let mut drop = None;
            for i in 0..self.project.clips.len() {
                let x = area.left() + self.project.begins(i) as f32 * zoom;
                let overlap = self.project.overlap(i) as f32 * zoom;
                let clip = &self.project.clips[i];
                let r = Rect::from_min_size(pos2(x, area.top() + 26.0), vec2((clip.len() as f32 * zoom - 2.0).max(6.0), 70.0));
                let response = ui.interact(r, ui.id().with(("clip", i)), Sense::click_and_drag());
                let near = |p: egui::Pos2| if p.x < r.left() + 7.0 { -1 } else if p.x > r.right() - 7.0 { 1 } else { 0 };
                if response.hover_pos().is_some_and(|p| near(p) != 0) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if response.clicked() || response.drag_started() {
                    self.selected = i;
                    self.player = None;
                }
                if response.drag_started() {
                    // Where the press began, before the pointer moved.
                    let origin = ui.input(|input| input.pointer.press_origin());
                    self.dragging = origin.map(|p| (i, near(p)));
                }
                let selected = self.selected == i;
                painter.rect(r, 8, if selected { Color32::from_rgb(40, 70, 120) } else { Color32::from_rgb(52, 52, 70) },
                    Stroke::new(if selected { 2.0_f32 } else { 1.0 }, if selected { BLUE } else { white(40) }), StrokeKind::Inside);
                let inside = painter.with_clip_rect(r.shrink(3.0).intersect(ui.clip_rect()));
                let key = format!("{}@{}", clip.path, clip.start as u64);
                match self.thumbs.get(&key) {
                    Some(Some(t)) => {
                        let at = Rect::from_min_size(r.min + vec2(3.0, 3.0), vec2(96.0, 54.0));
                        inside.image(t.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    Some(None) => {}
                    None => {
                        if let Some(f) = ffmpeg {
                            self.thumbs.insert(key.clone(), None);
                            let (f, file, at, tx) = (f.to_path_buf(), clip.path.clone(), if clip.photo { 0.0 } else { clip.start }, self.thumb_jobs.0.clone());
                            let repaint = ui.ctx().clone();
                            std::thread::spawn(move || {
                                let _ = tx.send((key, project::thumbnail(&f, &file, at)));
                                repaint.request_repaint();
                            });
                        }
                    }
                }
                inside.text(r.left_bottom() + vec2(5.0, -3.0), egui::Align2::LEFT_BOTTOM, clip.name(), egui::FontId::proportional(11.0), Color32::WHITE);
                if overlap > 0.5 {
                    painter.rect_filled(Rect::from_min_size(r.min, vec2(overlap, r.height())), 4, white(45));
                }
                if let Some((from, edge)) = self.dragging.filter(|d| d.0 == i) {
                    let moved = (response.drag_delta().x / zoom) as f64;
                    let clip = &mut self.project.clips[i];
                    let source = moved * clip.speed;
                    if edge < 0 && !clip.photo {
                        clip.start = (clip.start + source).clamp(0.0, clip.end - 0.1);
                    } else if edge > 0 {
                        clip.end = (clip.end + source).clamp(clip.start + 0.1, clip.source_len);
                    }
                    if response.drag_stopped() {
                        if edge == 0 {
                            drop = response.interact_pointer_pos().map(|p| (from, ((p.x - area.left()) / zoom) as f64));
                        }
                        self.dragging = None;
                    }
                }
            }
            if let Some((from, at)) = drop {
                let to = self.project.clip_at(at);
                let clip = self.project.clips.remove(from);
                self.project.clips.insert(to.min(self.project.clips.len()), clip);
                self.selected = to.min(self.project.clips.len() - 1);
            }
            let x = area.left() + self.time as f32 * zoom;
            painter.line_segment([pos2(x, area.top()), pos2(x, area.bottom())], Stroke::new(2.0_f32, RED));
        });
    }
}

impl App {
    /// The first screen: stream or edit.
    pub(super) fn chooser(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::same(16))).show(ctx, |ui| {
            let r = ui.max_rect();
            if ui.interact(r, ui.id().with("drag"), Sense::drag()).drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            ui.horizontal(|ui| match theme::traffic_lights(ui) {
                Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                _ => {}
            });
            let p = ui.painter().clone();
            p.text(r.center() - vec2(0.0, 170.0), egui::Align2::CENTER_CENTER, "What do you want to do?", egui::FontId::proportional(28.0), TEXT);
            let card = |x: f32, title: &str, text: &str, color: Color32| {
                let at = Rect::from_center_size(r.center() + vec2(x, 10.0), vec2(300.0, 230.0));
                let response = ui.interact(at, ui.id().with(title), Sense::click());
                p.rect(at, 22, white(if response.hovered() { 30 } else { 14 }), Stroke::new(1.0_f32, white(40)), StrokeKind::Inside);
                p.circle_filled(at.center() - vec2(0.0, 48.0), 38.0, color);
                p.circle_filled(at.center() - vec2(0.0, 48.0), 13.0, Color32::WHITE);
                p.text(at.center() + vec2(0.0, 26.0), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(20.0), TEXT);
                p.text(at.center() + vec2(0.0, 62.0), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), DIM);
                response.clicked()
            };
            let stream = card(-165.0, "Record / Live stream", "Scenes, sources, Twitch and YouTube", RED);
            let edit = card(165.0, "Edit videos", "Cut, color, titles, music, export", BLUE);
            if stream {
                self.phase = Phase::Main;
            }
            if edit {
                if self.editor.is_none() {
                    self.editor = Some(Editor::new(ctx));
                }
                self.phase = Phase::Edit;
            }
            if matches!(*self.updater.lock().unwrap(), update::State::Ready { .. }) {
                let at = Rect::from_center_size(r.center() + vec2(0.0, 180.0), vec2(150.0, 34.0));
                if ui.put(at, egui::Button::new("Update ready")).clicked() {
                    self.installing = Some(3);
                    self.phase = Phase::Loading;
                    self.launched = Instant::now();
                    setup::set_window(ctx, vec2(340.0, 420.0), vec2(340.0, 420.0));
                }
            }
        });
    }

    pub(super) fn edit(&mut self, ctx: &egui::Context, c: &Config) {
        let ffmpeg = self.ffmpeg.clone();
        if let Some(editor) = &mut self.editor {
            if editor.show(ctx, ffmpeg.as_deref(), &c.encoder) {
                editor.pause();
                self.phase = Phase::Choose;
            }
        }
    }
}
