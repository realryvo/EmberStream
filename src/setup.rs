//! The launch loading screen and the first-run setup assistant.
use super::*;
use crate::music::Music;

#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Loading,
    Setup,
    Main,
    Choose,
    Edit,
}

const LAST_STEP: usize = 6;

/// Resize the window and keep it centred on the screen.
pub fn set_window(ctx: &egui::Context, size: egui::Vec2, min: egui::Vec2) {
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    let size = monitor.map_or(size, |m| size.min(m - vec2(20.0, 50.0)));
    ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min.min(size)));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    if let Some(m) = monitor {
        let at = ((m - size) / 2.0).max(egui::Vec2::ZERO);
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(at.x, at.y)));
    }
}

/// The app mark: a flame-coloured rounded square with a record ring.
fn logo(p: &egui::Painter, center: egui::Pos2, size: f32) {
    let rect = Rect::from_center_size(center, egui::Vec2::splat(size));
    for i in 0..6 {
        let grow = (6 - i) as f32 * 3.0;
        p.rect_filled(rect.expand(grow), (size * 0.24 + grow) as u8, Color32::from_rgb(255, 100, 60).gamma_multiply(0.025));
    }
    p.rect_filled(rect, (size * 0.24) as u8, Color32::from_rgb(255, 106, 61));
    p.circle_filled(center, size * 0.27, Color32::WHITE);
    p.circle_filled(center, size * 0.20, Color32::from_rgb(255, 106, 61));
    p.circle_filled(center, size * 0.12, Color32::WHITE);
}

fn centered(p: &egui::Painter, at: egui::Pos2, text: &str, size: f32, color: Color32) {
    p.text(at, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size), color);
}

impl App {
    pub(super) fn loading(&mut self, ctx: &egui::Context, c: &Config) {
        let age = self.launched.elapsed().as_secs_f32();
        let (devices, picture) = {
            let audio = self.audio.lock().unwrap();
            (!audio.outputs.is_empty() || !audio.inputs.is_empty(), self.video.lock().unwrap().program.is_some())
        };
        let update = self.updater.lock().unwrap().clone();
        // At launch, an update that is ready installs itself.
        if self.installing.is_none() && !self.just_updated && matches!(update, update::State::Ready { .. }) {
            self.installing = Some(30);
        }
        let waiting = match &update {
            update::State::Checking => age < 5.0,
            update::State::Downloading(_) => age < 90.0,
            _ => false,
        };
        let status = if self.installing.is_some() || (self.just_updated && age < 2.2) {
            "Installing update…"
        } else if matches!(update, update::State::Downloading(_)) {
            "Downloading update…"
        } else if age < 0.6 {
            "Starting up…"
        } else if age < 1.2 {
            if self.ffmpeg.is_some() { "Loading video engine…" } else { "Looking for FFmpeg…" }
        } else if !devices && age < 2.0 {
            "Finding audio devices…"
        } else {
            "Preparing your scenes…"
        };
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
            let r = ui.max_rect();
            if ui.interact(r, ui.id().with("drag"), Sense::drag()).drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let p = ui.painter();
            let bob = (age * 2.4).sin() * 4.0;
            logo(p, r.center() - vec2(0.0, 60.0 - bob), 104.0);
            centered(p, r.center() + vec2(0.0, 40.0), "EmberStream", 22.0, TEXT);
            centered(p, r.center() + vec2(0.0, 72.0), status, 13.0, DIM);
            let track = Rect::from_center_size(r.center() + vec2(0.0, 112.0), vec2(180.0, 5.0));
            p.rect_filled(track, 3, white(30));
            let done = (age / 2.2).min(if picture { 1.0 } else { 0.9 });
            p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * done, 5.0)), 3, Color32::WHITE);
        });
        ctx.request_repaint();
        if self.installing.is_none() && !waiting && age > 2.2 && (picture || age > 6.0) {
            if c.setup_done {
                self.enter_main(ctx);
            } else {
                self.start_setup(ctx);
            }
        }
    }

    pub(super) fn start_setup(&mut self, ctx: &egui::Context) {
        self.phase = Phase::Setup;
        self.go_to(0);
        self.music = Some(Music::start());
        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        set_window(ctx, vec2(900.0, 660.0), vec2(860.0, 640.0));
    }

    pub(super) fn enter_main(&mut self, ctx: &egui::Context) {
        self.phase = Phase::Choose;
        self.music = None;
        self.dock = 0;
        self.tab = 0;
        set_window(ctx, vec2(1360.0, 840.0), vec2(1180.0, 720.0));
    }

    fn go_to(&mut self, step: usize) {
        self.step = step;
        self.step_since = Instant::now();
    }

    pub(super) fn setup(&mut self, ctx: &egui::Context, c: &mut Config) {
        // Each page rises gently into place.
        let t = (self.step_since.elapsed().as_secs_f32() / 0.45).min(1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::same(14))).show(ctx, |ui| {
            let r = ui.max_rect();
            let top = Rect::from_min_size(r.min, vec2(r.width(), 30.0));
            if ui.interact(top, ui.id().with("drag"), Sense::drag()).drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(top).layout(egui::Layout::left_to_right(egui::Align::Center)));
            match theme::traffic_lights(&mut bar) {
                Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                _ => {}
            }
            bar.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(music) = &self.music {
                    let muted = music.muted.load(Ordering::Relaxed);
                    if ui.button(if muted { "Music off" } else { "Music on" }).clicked() {
                        music.muted.store(!muted, Ordering::Relaxed);
                    }
                }
            });

            let card = Rect::from_min_max(pos2(r.left() + 60.0, r.top() + 42.0), pos2(r.right() - 60.0, r.bottom() - 62.0));
            ui.painter().rect(card, 24, Color32::from_rgba_unmultiplied(34, 34, 48, 180), Stroke::new(1.0_f32, white(30)), StrokeKind::Inside);
            let inside = card.shrink2(vec2(40.0, 26.0)).translate(vec2(0.0, (1.0 - ease) * 24.0));
            let mut page = ui.new_child(egui::UiBuilder::new().max_rect(inside).id_salt(("step", self.step)).layout(egui::Layout::top_down(egui::Align::Center)));
            page.set_clip_rect(card);
            page.set_opacity(ease);
            self.setup_page(&mut page, c);

            self.setup_footer(ui, ctx, c, Rect::from_min_max(pos2(card.left(), r.bottom() - 46.0), pos2(card.right(), r.bottom() - 6.0)));
        });
        ctx.request_repaint();
    }

    fn setup_footer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, c: &mut Config, rect: Rect) {
        for i in 0..=LAST_STEP {
            let x = rect.center().x + (i as f32 - LAST_STEP as f32 / 2.0) * 16.0;
            ui.painter().circle_filled(pos2(x, rect.center().y), 3.5, if i == self.step { Color32::WHITE } else { white(60) });
        }
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if self.step > 0 && theme::capsule(&mut left, Icon::None, "Back", white(22), 96.0).clicked() {
            self.go_to(self.step - 1);
        }
        if self.step < LAST_STEP && left.add(egui::Button::new(RichText::new("Skip setup").color(DIM)).frame(false)).clicked() {
            c.setup_done = true;
            self.enter_main(ctx);
        }
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
        let label = match self.step {
            0 => "Get Started",
            LAST_STEP => "Start Streaming",
            _ => "Continue",
        };
        if theme::capsule(&mut right, Icon::None, label, BLUE, 150.0).clicked() {
            if self.step == LAST_STEP {
                c.setup_done = true;
                self.enter_main(ctx);
            } else {
                self.go_to(self.step + 1);
            }
        }
    }

    fn title(ui: &mut egui::Ui, title: &str, detail: &str) {
        ui.label(RichText::new(title).size(28.0).strong());
        ui.label(RichText::new(detail).size(14.0).color(DIM));
        ui.add_space(14.0);
    }

    fn setup_page(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        match self.step {
            0 => {
                let r = ui.max_rect();
                let age = self.step_since.elapsed().as_secs_f32();
                const HELLO: [&str; 6] = ["Hello", "Hola", "Bonjour", "Ciao", "Olá", "Hallo"];
                let phase = (age / 2.4).fract();
                let fade = (phase / 0.2).min((1.0 - phase) / 0.2).clamp(0.0, 1.0);
                let p = ui.painter();
                logo(p, r.center() - vec2(0.0, 150.0), 84.0);
                centered(p, r.center() - vec2(0.0, 10.0), HELLO[(age / 2.4) as usize % HELLO.len()], 84.0, TEXT.gamma_multiply(fade));
                centered(p, r.center() + vec2(0.0, 90.0), "Welcome to EmberStream", 20.0, TEXT);
                centered(p, r.center() + vec2(0.0, 120.0), "Let's get you ready to go live.", 14.0, DIM);
            }
            1 => {
                Self::title(ui, "Video engine", "EmberStream uses FFmpeg to capture and encode. It installs once.");
                ui.add_space(50.0);
                if self.ffmpeg.is_some() {
                    ui.label(RichText::new("FFmpeg is installed").size(20.0).color(GREEN));
                } else if self.download.is_some() {
                    ui.add(egui::Spinner::new().size(34.0));
                    ui.label("Downloading, about 200 MB. You can keep going.");
                } else if theme::capsule(ui, Icon::None, "Install FFmpeg", BLUE, 180.0).clicked() {
                    self.install_ffmpeg();
                }
                if let Some((text, color, _)) = &self.message {
                    ui.add_space(12.0);
                    ui.label(RichText::new(text).color(*color));
                }
            }
            2 => {
                Self::title(ui, "Your screen", "Pick the display your viewers will see.");
                self.update_preview(ui.ctx());
                let size = vec2(448.0, 448.0 * c.height as f32 / c.width as f32);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().rect_filled(rect, 14, Color32::BLACK);
                if let Some(t) = &self.texture {
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().add(egui::epaint::RectShape::filled(rect, 14, Color32::WHITE).with_texture(t.id(), uv));
                }
                ui.add_space(12.0);
                let monitors = win::monitors();
                let row = monitors.len() as f32 * 158.0;
                ui.allocate_ui(vec2(row, 36.0), |ui| {
                    ui.horizontal(|ui| {
                        for (i, m) in monitors.iter().enumerate() {
                            let kind = Kind::Display { x: m.x, y: m.y, w: m.w, h: m.h };
                            let chosen = c.scenes[0].sources.iter().any(|s| s.kind == kind);
                            if theme::capsule(ui, Icon::None, &format!("Display {}", i + 1), if chosen { BLUE } else { white(22) }, 150.0).clicked() {
                                self.choose_display(c, kind);
                            }
                        }
                    });
                });
            }
            3 => {
                Self::title(ui, "Sound", "Speak and play something. The bars should move.");
                ui.add_space(30.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 18.0;
                    self.mixer(ui, c);
                });
            }
            4 => {
                Self::title(ui, "Where to stream", "Switch on your platforms. You can do this later too.");
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.destinations_tab(ui, c));
                });
            }
            5 => {
                Self::title(ui, "Quality", "Pick what matches your PC and upload speed.");
                ui.add_space(30.0);
                ui.allocate_ui(vec2(600.0, 160.0), |ui| {
                    ui.horizontal(|ui| {
                        for (name, detail, need, w, h, fps, kbps) in [
                            ("Smooth", "720p · 30 fps", "4 Mbps upload", 1280, 720, 30, 3000),
                            ("Sharp", "720p · 60 fps", "6 Mbps upload", 1280, 720, 60, 4500),
                            ("Max", "1080p · 60 fps", "8 Mbps, fast PC", 1920, 1080, 60, 6000),
                        ] {
                            let (rect, response) = ui.allocate_exact_size(vec2(188.0, 150.0), Sense::click());
                            let on = c.width == w && c.fps == fps && c.video_kbps == kbps;
                            let stroke = if on { Stroke::new(2.5_f32, BLUE) } else { Stroke::new(1.0_f32, white(26)) };
                            let p = ui.painter();
                            p.rect(rect, 16, white(if response.hovered() { 24 } else { 10 }), stroke, StrokeKind::Inside);
                            centered(p, rect.center() - vec2(0.0, 36.0), name, 22.0, TEXT);
                            centered(p, rect.center() + vec2(0.0, 6.0), detail, 14.0, TEXT);
                            centered(p, rect.center() + vec2(0.0, 36.0), need, 12.0, DIM);
                            if response.clicked() {
                                c.resize_canvas(w, h);
                                c.fps = fps;
                                c.video_kbps = kbps;
                            }
                        }
                    });
                });
                caption(ui, "Figures are for one platform. Each extra platform needs the same again.", DIM);
            }
            _ => {
                let r = ui.max_rect();
                let grow = (self.step_since.elapsed().as_secs_f32() / 0.5).min(1.0);
                let p = ui.painter();
                let at = r.center() - vec2(0.0, 70.0);
                p.circle_filled(at, 52.0 * grow, GREEN);
                let s = Stroke::new(8.0_f32, Color32::WHITE);
                p.line_segment([at + vec2(-22.0, 2.0) * grow, at + vec2(-6.0, 18.0) * grow], s);
                p.line_segment([at + vec2(-6.0, 18.0) * grow, at + vec2(24.0, -16.0) * grow], s);
                centered(p, r.center() + vec2(0.0, 30.0), "You're all set", 30.0, TEXT);
                centered(p, r.center() + vec2(0.0, 68.0), "Try a test recording before your first stream.", 14.0, DIM);
            }
        }
    }

    fn choose_display(&mut self, c: &mut Config, kind: Kind) {
        let (w, h) = (c.width, c.height);
        if let Some(s) = c.scenes[0].sources.iter_mut().find(|s| matches!(s.kind, Kind::Display { .. })) {
            s.kind = kind;
        } else {
            let id = c.next_id;
            c.next_id += 1;
            c.scenes[0].sources.insert(0, Source { id, name: "Screen".into(), kind, x: 0, y: 0, w, h, visible: true, opacity: 1.0, volume: 1.0, muted: false });
        }
        c.active = 0;
    }
}
