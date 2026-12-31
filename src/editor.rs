//! The start screen and the video editor.
use super::*;
use crate::project::{self, Clip, Export, Layer, LayerKind, Player, Project};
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
    selected_layer: Option<usize>,
    layer_import: Option<Receiver<Result<Layer, String>>>,
    layer_drag: Option<usize>,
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
    /// The finished export has been announced.
    announced: bool,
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

/// Every file on the timeline also shows in the media panel.
fn list_media(p: &mut Project) {
    for clip in &p.clips {
        if !p.media.iter().any(|m| m.path == clip.path) {
            p.media.push(clip.clone());
        }
    }
}

fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}

impl Editor {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut project: Project = std::fs::read_to_string(folder().join("project.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        list_media(&mut project);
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
            selected_layer: None,
            layer_import: None,
            layer_drag: None,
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
            announced: false,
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

    pub(super) fn import(&mut self, ffmpeg: &std::path::Path, files: Vec<String>) {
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

    fn add_layer(&mut self, ffmpeg: &std::path::Path, kind: LayerKind, file: String) {
        if self.project.clips.is_empty() || self.layer_import.is_some() {
            return;
        }
        let at = self.time.clamp(0.0, (self.project.duration() - 0.1).max(0.0));
        let (tx, rx) = channel();
        let ffmpeg = ffmpeg.to_path_buf();
        std::thread::spawn(move || {
            let result = match kind {
                LayerKind::Audio => project::probe_audio(&ffmpeg, &file, at),
                _ => project::probe(&ffmpeg, &file).map(|c| Layer::from_clip(c, at)),
            };
            let _ = tx.send(result);
        });
        self.layer_import = Some(rx);
    }

    fn insert_layer(&mut self, mut layer: Layer) {
        if self.project.clips.is_empty() { return; }
        let total = self.project.duration();
        layer.at = layer.at.clamp(0.0, (total - 0.1).max(0.0));
        layer.duration = layer.visible_len(total);
        self.project.layers.push(layer);
        self.selected_layer = Some(self.project.layers.len() - 1);
        self.player = None;
    }

    /// Pictures of titles and caption tracks; reused for playback and export.
    fn title_pictures(&mut self, w: u32, h: u32) -> (Vec<Option<PathBuf>>, Vec<Option<PathBuf>>) {
        let Editor { project, titles, font, .. } = self;
        let mut render = |text: &str, color: [u8; 3]| {
            let font = font.as_ref()?;
            if text.trim().is_empty() { return None; }
            let key = format!("{text}|{color:?}|{w}x{h}");
            if let Some(path) = titles.get(&key) { return Some(path.clone()); }
            let f = crate::video::render_text(font, text, color, w, (h / 8).max(16));
            let mut data = f.data.clone();
            for p in data.chunks_exact_mut(4) { p.swap(0, 2); }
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
        };
        let clips = project.clips.iter().map(|clip| render(&clip.title, clip.title_color)).collect();
        let layers = project.layers.iter().map(|layer| {
            if layer.kind == LayerKind::Caption { render(&layer.text, layer.color) } else { None }
        }).collect();
        (clips, layers)
    }

    fn preview_size(&self) -> (u32, u32) {
        let (w, h) = (self.project.width as f32, self.project.height as f32);
        let k = 640.0 / w.max(h);
        (((w * k) as u32) & !1, ((h * k) as u32) & !1)
    }

    fn graph_here(&mut self) -> (project::Graph, f64, u32, u32) {
        let (w, h) = self.preview_size();
        let (titles, captions) = self.title_pictures(w, h);
        let first = if self.project.layers.is_empty() { self.project.clip_at(self.time) } else { 0 };
        let into = (self.time - self.project.begins(first)).max(0.0);
        (project::graph_with_layers(&self.project, first, w, h, 30, &titles, &captions), into, w, h)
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
        // Changes to a clip/layer apply equally to playback and export; rebuild the preview.
        if self.player.is_some() && self.project != self.committed { self.pause(); }
        if let Some(rx) = &self.layer_import {
            match rx.try_recv() {
                Ok(result) => {
                    self.layer_import = None;
                    match result {
                        Ok(layer) => self.insert_layer(layer),
                        Err(e) => self.message = e,
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.layer_import = None;
                    self.message = "Layer import interrupted".into();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        if let Some(rx) = &self.importing {
            loop {
                match rx.try_recv() {
                    Ok(Ok(clip)) => {
                        if !self.project.media.iter().any(|m| m.path == clip.path) {
                            self.project.media.push(clip.clone());
                        }
                        self.project.clips.push(clip);
                        self.selected = self.project.clips.len() - 1;
                        self.selected_layer = None;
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
        self.selected_layer = self.selected_layer.filter(|i| *i < self.project.layers.len());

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
        self.selected_layer = None;
        self.selected = self.selected.min(self.project.clips.len().saturating_sub(1));
        self.player = None;
        self.save();
    }

    fn delete(&mut self) {
        if let Some(i) = self.selected_layer.take() {
            if i < self.project.layers.len() {
                self.project.layers.remove(i);
                self.player = None;
            }
            return;
        }
        if self.selected < self.project.clips.len() {
            self.player = None;
            self.project.clips.remove(self.selected);
            self.selected = self.selected.saturating_sub(1);
        }
    }

    fn split(&mut self) {
        if self.selected_layer.is_some() {
            self.message = "Trim a layer using its Start, Source in and Duration controls".into();
            return;
        }
        match self.project.split(self.time) {
            Some(i) => self.selected = i,
            None => self.message = "Move the playhead inside a clip to split it".into(),
        }
    }

    fn export_now(&mut self, ffmpeg: &std::path::Path, encoder: &str) {
        let Some(mut file) = pick_save("MP4 video", "mp4") else { return };
        file.set_extension("mp4");
        if self.project.clips.iter().any(|c| std::path::Path::new(&c.path) == file)
            || self.project.layers.iter().any(|c| c.kind != LayerKind::Caption && std::path::Path::new(&c.path) == file)
            || (!self.project.music.is_empty() && std::path::Path::new(&self.project.music) == file) {
            self.message = "Pick a different name: that file is used in the project".into();
            return;
        }
        self.player = None;
        let (w, h, fps) = (self.project.width, self.project.height, self.project.fps);
        let (titles, captions) = self.title_pictures(w, h);
        let graph = project::graph_with_layers(&self.project, 0, w, h, fps, &titles, &captions);
        match Export::start(ffmpeg, graph, encoder, file) {
            Ok(e) => {
                self.export = Some(e);
                self.announced = false;
            }
            Err(e) => self.message = e,
        }
    }

    /// The result of an export that has just ended, given out once.
    pub fn take_finished(&mut self) -> Option<Result<String, String>> {
        let export = self.export.as_ref().filter(|_| !self.announced)?;
        let result = export.result.lock().unwrap().clone()?;
        self.announced = true;
        Some(result.map(|()| export.file.display().to_string()))
    }

    /// Draws the whole editor. Returns true when the user presses Home.
    pub fn show(&mut self, ctx: &egui::Context, ffmpeg: Option<&std::path::Path>, encoder: &str, layout: &mut Vec<panels::Slot>, locked: &mut bool, rail: impl FnOnce(&egui::Context)) -> bool {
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

        egui::TopBottomPanel::top("edit-top").show_separator_line(false).frame(egui::Frame::new().fill(theme::BAR).inner_margin(egui::Margin::symmetric(14, 7))).show(ctx, |ui| {
            let bar = ui.interact(ui.max_rect(), ui.id().with("titlebar"), Sense::click_and_drag());
            if bar.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(34.0);
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                match theme::traffic_lights(ui) {
                    Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                    Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                    Some(Light::Zoom) => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    None => {}
                }
                ui.add_space(8.0);
                wordmark(ui);
                ui.add_space(8.0);
                home = ui.button("Home").clicked();
                panels::menu(ui, layout, &EDIT_PANELS, locked);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ready = !self.project.clips.is_empty() && self.export.is_none();
                    if theme::capsule(ui, Icon::None, "EXPORT", ACCENT, 96.0).clicked() && ready {
                        if let Some(f) = ffmpeg {
                            self.export_now(f, encoder);
                        }
                    }
                    if ui.button("New").on_hover_text("Clear the timeline (Undo brings it back)").clicked() {
                        self.player = None;
                        self.project = Project::default();
                        self.selected_layer = None;
                        self.selected = 0;
                        self.layer_import = None;
                        self.importing = None;
                        self.time = 0.0;
                    }
                    if ui.button("Open…").clicked() {
                        let file = pick_files("EmberStream project", &["json"]).into_iter().next();
                        match file.and_then(|f| std::fs::read_to_string(f).ok()).map(|t| serde_json::from_str(&t)) {
                            Some(Ok(p)) => {
                                self.project = p;
                                self.pause();
                                self.selected_layer = None;
                                self.selected = 0;
                                self.layer_import = None;
                                self.importing = None;
                                self.time = 0.0;
                                list_media(&mut self.project);
                            }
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

        // After the top bar, so the bar spans the whole window.
        rail(ctx);

        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::same(4))).show(ctx, |ui| {
            let area = ui.available_rect_before_wrap();
            let fixed = *locked;
            panels::show(ui, area, layout, &EDIT_PANELS, fixed, |ui, id| {
                let scroll = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| add(ui));
                };
                match id {
                    "media" => self.media(ui, ffmpeg),
                    "preview" => self.viewer(ui, ffmpeg),
                    "clip" => scroll(ui, &mut |ui| self.inspector(ui)),
                    "project" => scroll(ui, &mut |ui| self.project_settings(ui)),
                    _ => self.timeline(ui, ffmpeg),
                }
            });
        });
        self.export_window(ctx);
        home
    }

    /// A small picture of a moment in a file, made in the background the first time.
    fn thumb(&mut self, ctx: &egui::Context, ffmpeg: Option<&std::path::Path>, clip: &Clip) -> Option<egui::TextureId> {
        let key = format!("{}@{}", clip.path, clip.start as u64);
        if let Some(t) = self.thumbs.get(&key) {
            return t.as_ref().map(|t| t.id());
        }
        let f = ffmpeg?.to_path_buf();
        self.thumbs.insert(key.clone(), None);
        let (file, at, tx) = (clip.path.clone(), if clip.photo { 0.0 } else { clip.start }, self.thumb_jobs.0.clone());
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((key, project::thumbnail(&f, &file, at)));
            repaint.request_repaint();
        });
        None
    }

    fn media(&mut self, ui: &mut egui::Ui, ffmpeg: Option<&std::path::Path>) {
        if theme::capsule(ui, Icon::None, "+ Import", theme::RAISED, ui.available_width()).clicked() {
            if let Some(f) = ffmpeg {
                self.import(f, pick_files("Video and photos", &VIDEO_TYPES));
            }
        }
        let (mut add, mut remove, mut layer) = (None, None, None);
        egui::ScrollArea::vertical().id_salt("media").auto_shrink([false, false]).show(ui, |ui| {
            if self.project.media.is_empty() {
                theme::caption(ui, "Imported videos and photos are listed here. You can also drag files onto the window.", DIM);
            }
            for i in 0..self.project.media.len() {
                let clip = self.project.media[i].clone();
                let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
                let p = ui.painter().clone();
                if response.hovered() {
                    p.rect_filled(r, 5, white(10));
                }
                let at = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(72.0, 42.0));
                p.rect_filled(at, 4, Color32::BLACK);
                if let Some(t) = self.thumb(ui.ctx(), ffmpeg, &clip) {
                    p.image(t, at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                let text = p.with_clip_rect(Rect::from_min_max(pos2(at.right() + 8.0, r.top()), r.max).intersect(ui.clip_rect()));
                text.text(pos2(at.right() + 8.0, r.top() + 16.0), egui::Align2::LEFT_CENTER, clip.name(), egui::FontId::proportional(12.5), TEXT);
                let detail = if clip.photo { "Photo".to_string() } else { clock(clip.source_len) };
                text.text(pos2(at.right() + 8.0, r.top() + 35.0), egui::Align2::LEFT_CENTER, detail, egui::FontId::proportional(11.0), DIM);
                let response = response.on_hover_text("Click to add to the end of the timeline. Right-click to remove.");
                if response.clicked() {
                    add = Some(clip);
                }
                response.context_menu(|ui| {
                    if ui.add_enabled(!self.project.clips.is_empty(), egui::Button::new("Add as overlay at playhead")).clicked() {
                        layer = Some(Layer::from_clip(self.project.media[i].clone(), self.time));
                        ui.close_menu();
                    }
                    if ui.button("Remove from media").clicked() {
                        remove = Some(i);
                        ui.close_menu();
                    }
                });
            }
        });
        if let Some(clip) = add {
            self.project.clips.push(clip);
            self.selected = self.project.clips.len() - 1;
            self.selected_layer = None;
        }
        if let Some(i) = remove {
            self.project.media.remove(i);
        }
        if let Some(layer) = layer { self.insert_layer(layer); }
    }

    fn viewer(&mut self, ui: &mut egui::Ui, ffmpeg: Option<&std::path::Path>) {
        let all = ui.available_rect_before_wrap();
        let area = all.with_max_y(all.bottom() - 40.0);
        let (w, h) = (self.project.width as f32, self.project.height as f32);
        let k = (area.width() / w).min(area.height() / h).max(0.0);
        let r = Rect::from_center_size(area.center(), vec2(w * k, h * k));
        ui.painter().rect_filled(r, 4, Color32::BLACK);
        match &self.texture {
            Some(t) => {
                ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                let text = if ffmpeg.is_none() {
                    "FFmpeg is needed: open the Stream screen to install it"
                } else if self.project.clips.is_empty() {
                    "Press Import, or drag videos here"
                } else {
                    "Loading preview…"
                };
                ui.painter().with_clip_rect(area).text(area.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), DIM);
            }
        }
        let bar = all.with_min_y(all.bottom() - 34.0);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let (icon, label) = if self.player.is_some() { (Icon::Stop, "Pause") } else { (Icon::Play, "Play") };
        if theme::capsule(&mut ui, icon, label, ACCENT, 90.0).clicked() {
            if let Some(f) = ffmpeg {
                self.toggle_play(f);
            }
        }
        ui.label(format!("{} / {}", clock(self.time), clock(self.project.duration())));
        if !self.message.is_empty() {
            ui.add(egui::Label::new(RichText::new(&self.message).size(11.5).color(YELLOW)).truncate());
        }
    }

    fn export_window(&mut self, ctx: &egui::Context) {
        let Some(export) = &self.export else { return };
        let done = export.result.lock().unwrap().clone();
        let mut close = false;
        egui::Window::new("Export").collapsible(false).resizable(false)
            .frame(theme::glass().fill(theme::PANEL).inner_margin(egui::Margin::same(18)))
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
        if let Some(i) = self.selected_layer.filter(|i| *i < self.project.layers.len()) {
            self.layer_inspector(ui, i);
            return;
        }
        if self.project.clips.is_empty() {
            theme::caption(ui, "Add a clip to the timeline to edit it.", DIM);
        }
        if let Some(clip) = self.project.clips.get_mut(self.selected) {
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
    }

    fn layer_inspector(&mut self, ui: &mut egui::Ui, i: usize) {
        let total = self.project.duration();
        let layer = &mut self.project.layers[i];
        let label = match layer.kind {
            LayerKind::Visual => "VIDEO / IMAGE OVERLAY",
            LayerKind::Audio => "AUDIO LAYER",
            LayerKind::Caption => "CAPTION",
        };
        theme::heading(ui, label);
        ui.add(egui::Label::new(RichText::new(layer.name()).strong()).truncate());
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Start (s)");
            changed |= ui.add(egui::DragValue::new(&mut layer.at).range(0.0..=total.max(0.0)).speed(0.05).max_decimals(2)).changed();
            ui.label("Length (s)");
            changed |= ui.add(egui::DragValue::new(&mut layer.duration).range(0.1..=total.max(0.1)).speed(0.05).max_decimals(2)).changed();
        });
        if layer.kind != LayerKind::Caption && !layer.photo {
            ui.horizontal(|ui| {
                ui.label("Source in (s)");
                changed |= ui.add(egui::DragValue::new(&mut layer.source_in).range(0.0..=(layer.source_len - 0.1).max(0.0)).speed(0.05)).changed();
            });
        }
        if changed { layer.duration = layer.visible_len(total).max(0.1); }
        if layer.visible_len(total) < layer.duration - 0.01 {
            theme::caption(ui, "Only the part inside the main timeline/source is rendered.", YELLOW);
        }
        ui.separator();
        if layer.kind == LayerKind::Audio {
            theme::heading(ui, "AUDIO");
            ui.add(egui::Slider::new(&mut layer.volume, 0.0..=2.0).text("Volume"));
            ui.add(egui::Slider::new(&mut layer.fade_in, 0.0..=5.0).text("Fade in (s)"));
            ui.add(egui::Slider::new(&mut layer.fade_out, 0.0..=5.0).text("Fade out (s)"));
        } else {
            if layer.kind == LayerKind::Caption {
                theme::heading(ui, "CAPTION TEXT");
                ui.text_edit_singleline(&mut layer.text);
                ui.color_edit_button_srgb(&mut layer.color);
                ui.separator();
            } else {
                ui.checkbox(&mut layer.chroma_key, "Remove green screen");
                theme::caption(ui, "Overlay video is silent. Add its audio separately if needed.", DIM);
            }
            theme::heading(ui, "POSITION & SIZE");
            ui.add(egui::Slider::new(&mut layer.x, 0.0..=1.0).text("Left"));
            ui.add(egui::Slider::new(&mut layer.y, 0.0..=1.0).text("Top"));
            ui.add(egui::Slider::new(&mut layer.width, 0.05..=1.0).text("Width"));
            ui.add(egui::Slider::new(&mut layer.opacity, 0.0..=1.0).text("Opacity"));
            ui.separator();
            theme::heading(ui, "MOTION");
            ui.checkbox(&mut layer.animate, "Animate position");
            if layer.animate {
                ui.add(egui::Slider::new(&mut layer.end_x, 0.0..=1.0).text("End left"));
                ui.add(egui::Slider::new(&mut layer.end_y, 0.0..=1.0).text("End top"));
                theme::caption(ui, "Moves from start to end position over the layer's visible duration.", DIM);
            }
        }
        ui.separator();
        let n = self.project.layers.len();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(i > 0, egui::Button::new("Send back")).clicked() {
                self.project.layers.swap(i, i - 1);
                self.selected_layer = Some(i - 1);
            }
            if ui.add_enabled(i + 1 < n, egui::Button::new("Bring front")).clicked() {
                self.project.layers.swap(i, i + 1);
                self.selected_layer = Some(i + 1);
            }
        });
    }

    fn project_settings(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().slider_width = 90.0;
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
        ui.horizontal_wrapped(|ui| {
            let ready = !self.project.clips.is_empty() && self.layer_import.is_none() && self.export.is_none();
            if ui.add_enabled(ready && ffmpeg.is_some(), egui::Button::new("+ Overlay")).clicked() {
                if let (Some(f), Some(file)) = (ffmpeg, pick_files("Video / image overlay", &VIDEO_TYPES).into_iter().next()) {
                    self.add_layer(f, LayerKind::Visual, file);
                }
            }
            if ui.add_enabled(ready && ffmpeg.is_some(), egui::Button::new("+ Audio")).clicked() {
                if let (Some(f), Some(file)) = (ffmpeg, pick_files("Audio layer", &["mp3", "wav", "m4a", "aac", "ogg", "flac", "mp4", "mkv", "mov"]).into_iter().next()) {
                    self.add_layer(f, LayerKind::Audio, file);
                }
            }
            if ui.add_enabled(ready, egui::Button::new("+ Caption")).clicked() {
                self.insert_layer(Layer::caption(self.time));
            }
            if self.layer_import.is_some() { ui.label("Importing layer…"); }
            if self.project.clips.is_empty() { ui.label("Import a main video first"); }
            ui.separator();
            if ui.add_enabled(self.selected_layer.is_none(), egui::Button::new("Split (S)")).clicked() {
                self.split();
            }
            let n = self.project.clips.len();
            if let Some(i) = self.selected_layer.filter(|i| *i < self.project.layers.len()) {
                if ui.button("Duplicate").clicked() {
                    let layer = self.project.layers[i].clone();
                    self.project.layers.insert(i + 1, layer);
                    self.selected_layer = Some(i + 1);
                }
                if ui.button("Delete").clicked() { self.delete(); }
            } else {
                if ui.add_enabled(n > 0, egui::Button::new("Duplicate")).clicked() {
                    let copy = self.project.clips[self.selected].clone();
                    self.project.clips.insert(self.selected + 1, copy);
                    self.selected += 1;
                }
                if ui.add_enabled(n > 0, egui::Button::new("Delete")).clicked() { self.delete(); }
                if ui.add_enabled(self.selected > 0 && n > 0, egui::Button::new("Move left")).clicked() {
                    self.project.clips.swap(self.selected, self.selected - 1);
                    self.selected -= 1;
                }
                if ui.add_enabled(self.selected + 1 < n, egui::Button::new("Move right")).clicked() {
                    self.project.clips.swap(self.selected, self.selected + 1);
                    self.selected += 1;
                }
            }
            ui.separator();
            ui.label("Zoom");
            ui.add(egui::Slider::new(&mut self.zoom, 4.0..=200.0).logarithmic(true).show_value(false));
        });
        egui::ScrollArea::both().auto_shrink([false, false]).drag_to_scroll(false).show(ui, |ui| {
            let zoom = self.zoom;
            let width = (self.project.duration() as f32 * zoom + 120.0).max(ui.available_width() - 94.0);
            let (area, _) = ui.allocate_exact_size(vec2(width + 94.0, 154.0 + self.project.layers.len() as f32 * 35.0), Sense::hover());
            let gutter = area.left();
            let area = Rect::from_min_max(area.min + vec2(94.0, 0.0), area.max);
            let label = |p: &egui::Painter, y: f32, text: &str| {
                p.text(pos2(gutter + 4.0, y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(11.0), DIM);
            };
            let ruler = Rect::from_min_size(area.min, vec2(width, 20.0));
            let seek = ui.interact(ruler, ui.id().with("ruler"), Sense::click_and_drag());
            if let Some(p) = seek.interact_pointer_pos() {
                self.player = None;
                self.time = ((p.x - area.left()) / zoom).max(0.0) as f64;
            }
            let painter = ui.painter().clone();
            label(&painter, area.top() + 36.0, "TITLES");
            label(&painter, area.top() + 86.0, "MAIN VIDEO");
            label(&painter, area.top() + 138.0, "MUSIC");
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
                let r = Rect::from_min_size(pos2(x, area.top() + 52.0), vec2((clip.len() as f32 * zoom - 2.0).max(6.0), 70.0));
                let response = ui.interact(r, ui.id().with(("clip", i)), Sense::click_and_drag());
                let near = |p: egui::Pos2| if p.x < r.left() + 7.0 { -1 } else if p.x > r.right() - 7.0 { 1 } else { 0 };
                if response.hover_pos().is_some_and(|p| near(p) != 0) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if response.clicked() || response.drag_started() {
                    self.selected = i;
                    self.selected_layer = None;
                    self.player = None;
                }
                if response.drag_started() {
                    // Where the press began, before the pointer moved.
                    let origin = ui.input(|input| input.pointer.press_origin());
                    self.dragging = origin.map(|p| (i, near(p)));
                }
                let selected = self.selected_layer.is_none() && self.selected == i;
                painter.rect(r, 8, if selected { Color32::from_rgb(70, 52, 52) } else { Color32::from_rgb(39, 54, 79) },
                    Stroke::new(if selected { 2.0_f32 } else { 1.0 }, if selected { ACCENT } else { white(40) }), StrokeKind::Inside);
                let inside = painter.with_clip_rect(r.shrink(3.0).intersect(ui.clip_rect()));
                let clip = clip.clone();
                if let Some(picture) = self.thumb(ui.ctx(), ffmpeg, &clip) {
                    let at = Rect::from_min_size(r.min + vec2(3.0, 3.0), vec2(96.0, 54.0));
                    inside.image(picture, at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                // The title sits on its own row above the clip.
                if !clip.title.trim().is_empty() {
                    let row = Rect::from_min_size(pos2(r.left(), area.top() + 24.0), vec2(r.width(), 24.0));
                    painter.rect_filled(row, 5, Color32::from_rgb(74, 58, 30));
                    painter.with_clip_rect(row.shrink(3.0).intersect(ui.clip_rect())).text(row.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, &clip.title, egui::FontId::proportional(11.5), TEXT);
                    if ui.interact(row, ui.id().with(("title", i)), Sense::click()).clicked() {
                        self.selected = i;
                        self.selected_layer = None;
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
            if !self.project.music.is_empty() {
                let length = (self.project.duration() as f32 * zoom - 2.0).max(40.0);
                let row = Rect::from_min_size(pos2(area.left(), area.top() + 126.0), vec2(length, 24.0));
                painter.rect_filled(row, 5, Color32::from_rgb(35, 64, 47));
                let name = std::path::Path::new(&self.project.music).file_name().map_or_else(|| self.project.music.clone(), |n| n.to_string_lossy().into_owned());
                painter.with_clip_rect(row.shrink(3.0).intersect(ui.clip_rect())).text(row.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(11.5), TEXT);
            }
            // Independent lanes are drawn in stacking order, each at its absolute time.
            let total = self.project.duration();
            for i in 0..self.project.layers.len() {
                let layer = &mut self.project.layers[i];
                let y = area.top() + 154.0 + i as f32 * 35.0;
                let (name, color) = match layer.kind {
                    LayerKind::Visual => ("OVERLAY", Color32::from_rgb(61, 53, 108)),
                    LayerKind::Audio => ("AUDIO", Color32::from_rgb(32, 82, 65)),
                    LayerKind::Caption => ("CAPTION", Color32::from_rgb(104, 76, 36)),
                };
                label(&painter, y + 16.0, name);
                let len = layer.visible_len(total);
                let r = Rect::from_min_size(pos2(area.left() + layer.at as f32 * zoom, y + 2.0), vec2((len as f32 * zoom - 2.0).max(6.0), 29.0));
                let response = ui.interact(r, ui.id().with(("layer", i)), Sense::click_and_drag());
                if response.clicked() || response.drag_started() {
                    self.selected_layer = Some(i);
                    self.player = None;
                }
                if response.drag_started() {
                    self.layer_drag = Some(i);
                }
                if self.layer_drag == Some(i) {
                    if response.dragged() || response.drag_stopped() {
                        layer.at = (layer.at + response.drag_delta().x as f64 / zoom as f64).clamp(0.0, (total - 0.1).max(0.0));
                    }
                    if response.drag_stopped() { self.layer_drag = None; }
                }
                let selected = self.selected_layer == Some(i);
                painter.rect(r, 5, color, Stroke::new(if selected { 2.0_f32 } else { 1.0 }, if selected { ACCENT } else { white(40) }), StrokeKind::Inside);
                painter.with_clip_rect(r.shrink(3.0).intersect(ui.clip_rect())).text(r.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER,
                    layer.name(), egui::FontId::proportional(11.0), TEXT);
                response.on_hover_text(format!("{} • {} — {}. Drag to move; select to trim.", name, clock(layer.at), clock(layer.at + len)));
            }
            let x = area.left() + self.time as f32 * zoom;
            painter.line_segment([pos2(x, area.top()), pos2(x, area.bottom())], Stroke::new(2.0_f32, RED));
        });
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Home,
    Stream,
    Games,
    Edit,
    Settings,
}

/// The icons are drawn, so they look the same with any font.
fn glyph(p: &egui::Painter, c: egui::Pos2, g: Glyph, k: f32, color: Color32) {
    let s = Stroke::new(1.6_f32 * k.sqrt(), color);
    let at = |x: f32, y: f32| c + vec2(x, y) * k;
    let line = |a: egui::Pos2, b: egui::Pos2| {
        p.line_segment([a, b], s);
    };
    match g {
        Glyph::Home => {
            line(at(-8.0, -1.0), at(0.0, -8.0));
            line(at(0.0, -8.0), at(8.0, -1.0));
            p.rect_stroke(Rect::from_min_max(at(-5.5, -1.0), at(5.5, 7.5)), 1, s, StrokeKind::Middle);
        }
        Glyph::Stream => {
            p.circle_stroke(c, 8.0 * k, s);
            p.circle_filled(c, 3.5 * k, color);
        }
        Glyph::Games => {
            let r = Rect::from_center_size(c, vec2(18.0, 12.0) * k);
            p.rect_stroke(r, 4, s, StrokeKind::Middle);
            line(at(-5.0, -3.0), at(-5.0, 3.0));
            line(at(-8.0, 0.0), at(-2.0, 0.0));
            p.circle_filled(at(4.0, -1.8), 1.4 * k, color);
            p.circle_filled(at(7.0, 1.8), 1.4 * k, color);
        }
        Glyph::Edit => {
            p.circle_stroke(at(-5.0, 5.0), 3.0 * k, s);
            p.circle_stroke(at(5.0, 5.0), 3.0 * k, s);
            line(at(-3.0, 3.0), at(6.0, -8.0));
            line(at(3.0, 3.0), at(-6.0, -8.0));
        }
        Glyph::Settings => {
            p.circle_stroke(c, 5.0 * k, s);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin()) * k;
                line(c + d * 5.5, c + d * 9.0);
            }
        }
    }
}

impl App {
    pub(super) fn busy(&self) -> bool {
        self.stream.is_some() || self.record.is_some() || self.preparing.is_some()
    }

    pub(super) fn open_editor(&mut self, ctx: &egui::Context) {
        if self.editor.is_none() {
            self.editor = Some(Editor::new(ctx));
        }
        self.phase = Phase::Edit;
    }

    pub(super) fn any_busy(&self) -> bool {
        self.busy() || self.games.busy()
    }

    /// The strip of icons down the left side, on every screen.
    pub(super) fn rail(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("rail").exact_width(54.0).resizable(false).frame(egui::Frame::new().fill(theme::BAR)).show(ctx, |ui| {
            let all = ui.max_rect();
            let busy = self.busy();
            let items = [
                (Glyph::Home, "Home", Phase::Choose, all.top() + 30.0),
                (Glyph::Stream, "Record and stream", Phase::Main, all.top() + 78.0),
                (Glyph::Games, "Gaming captures", Phase::Games, all.top() + 126.0),
                (Glyph::Edit, "Edit videos", Phase::Edit, all.top() + 174.0),
            ];
            let button = |ui: &mut egui::Ui, g: Glyph, hint: &str, y: f32, on: bool| {
                let r = Rect::from_center_size(pos2(all.center().x, y), vec2(40.0, 40.0));
                let response = ui.interact(r, ui.id().with(hint), Sense::click());
                if on {
                    ui.painter().rect_filled(r, 8, ACCENT.gamma_multiply(0.14));
                } else if response.hovered() {
                    ui.painter().rect_filled(r, 8, white(12));
                }
                glyph(ui.painter(), r.center(), g, 1.0, if on { ACCENT } else { DIM });
                response.on_hover_text(hint).clicked()
            };
            for (g, hint, phase, y) in items {
                let here = self.phase == phase;
                if phase == Phase::Games && self.games.active() {
                    ui.painter().circle_filled(pos2(all.right()-8.0, y-14.0), 3.0, RED);
                }
                if button(ui, g, hint, y, here) && !here {
                    if busy && phase != Phase::Main {
                        self.say("Stop streaming and recording first.", YELLOW);
                    } else {
                        if let Some(editor) = &mut self.editor {
                            editor.pause();
                        }
                        match phase {
                            Phase::Edit => self.open_editor(ctx),
                            other => self.phase = other,
                        }
                    }
                }
            }
            if button(ui, Glyph::Settings, "Settings", all.bottom() - 30.0, self.show_settings) {
                self.show_settings = !self.show_settings;
            }
        });
    }

    /// The first screen: stream or edit.
    pub(super) fn chooser(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("home-top").show_separator_line(false).frame(egui::Frame::new().fill(theme::BAR).inner_margin(egui::Margin::symmetric(14, 7))).show(ctx, |ui| {
            if ui.interact(ui.max_rect(), ui.id().with("titlebar"), Sense::drag()).drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            ui.horizontal(|ui| {
                ui.set_min_height(34.0);
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                match theme::traffic_lights(ui) {
                    Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                    Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                    Some(Light::Zoom) => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                    None => {}
                }
                ui.add_space(8.0);
                wordmark(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(12.0).color(DIM));
                });
            });
        });
        self.rail(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            let r = ui.max_rect();
            let p = ui.painter().clone();
            p.text(r.center() - vec2(0.0, 190.0), egui::Align2::CENTER_CENTER, "What do you want to do?", egui::FontId::proportional(28.0), TEXT);
            p.text(r.center() - vec2(0.0, 156.0), egui::Align2::CENTER_CENTER, "You can switch any time from the left bar.", egui::FontId::proportional(13.5), DIM);
            let w = ((r.width() - 90.0) / 3.0).min(340.0);
            let mut card = |x: f32, g: Glyph, title: &str, text: &str, label: &str, fill: Color32| {
                let at = Rect::from_min_size(r.center() + vec2(x, -110.0), vec2(w, 260.0));
                p.rect(at, 10, theme::PANEL, Stroke::new(1.0_f32, theme::LINE), StrokeKind::Inside);
                let icon = Rect::from_min_size(at.min + vec2(28.0, 28.0), vec2(52.0, 52.0));
                p.rect_filled(icon, 9, ACCENT.gamma_multiply(0.14));
                glyph(&p, icon.center(), g, 1.4, ACCENT);
                p.text(at.min + vec2(28.0, 110.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(21.0), TEXT);
                let galley = p.layout(text.to_owned(), egui::FontId::proportional(13.5), DIM, w - 56.0);
                p.galley(at.min + vec2(28.0, 134.0), galley, DIM);
                let place = Rect::from_min_size(pos2(at.left() + 28.0, at.bottom() - 62.0), vec2(w - 56.0, 34.0));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place).id_salt(title));
                theme::capsule(&mut child, Icon::None, label, fill, place.width()).clicked()
            };
            let stream = card(-w * 1.5 - 14.0, Glyph::Stream, "Record or stream", "Set up scenes and sources, then record or go live to Twitch and YouTube.", "Open studio", ACCENT);
            let games = card(-w * 0.5, Glyph::Games, "Gaming captures", "Auto-record supported games, create highlights and share clips.", "Open captures", theme::RAISED);
            let edit = card(w * 0.5 + 14.0, Glyph::Edit, "Edit videos", "Cut, trim, add titles, filters, transitions and music, then export.", "Open editor", theme::RAISED);
            if games { self.phase = Phase::Games; }
            if stream {
                self.phase = Phase::Main;
            }
            if edit {
                self.open_editor(ctx);
            }
            if !self.any_busy() && matches!(*self.updater.lock().unwrap(), update::State::Ready { .. }) {
                let at = Rect::from_center_size(r.center() + vec2(0.0, 185.0), vec2(150.0, 34.0));
                if ui.put(at, egui::Button::new("Update ready")).clicked() {
                    self.installing = Some(3);
                    self.phase = Phase::Loading;
                    self.launched = Instant::now();
                    setup::set_window(ctx, vec2(340.0, 420.0), vec2(340.0, 420.0));
                }
            }
        });
    }

    pub(super) fn edit(&mut self, ctx: &egui::Context, c: &mut Config) {
        let ffmpeg = self.ffmpeg.clone();
        let ffmpeg = ffmpeg.as_deref();
        // The editor is taken out while it draws so the rail can be used alongside it.
        let Some(mut editor) = self.editor.take() else { return };
        panels::sync(&mut c.edit_layout, &EDIT_PANELS);
        let home = editor.show(ctx, ffmpeg, &c.encoder, &mut c.edit_layout, &mut c.lock_layout, |ctx| self.rail(ctx));
        if home || self.phase != Phase::Edit {
            editor.pause();
        }
        if home {
            self.phase = Phase::Choose;
        }
        self.editor = Some(editor);
    }
}

const EDIT_PANELS: [panels::Spec; 5] = [
    panels::Spec { id: "media", title: "Media", at: [0.0, 0.0, 0.2, 0.4], open: true },
    panels::Spec { id: "project", title: "Project and music", at: [0.0, 0.4, 0.2, 0.22], open: true },
    panels::Spec { id: "preview", title: "Preview", at: [0.2, 0.0, 0.55, 0.62], open: true },
    panels::Spec { id: "clip", title: "Clip / Layer", at: [0.75, 0.0, 0.25, 0.62], open: true },
    panels::Spec { id: "timeline", title: "Timeline", at: [0.0, 0.62, 1.0, 0.38], open: true },
];
