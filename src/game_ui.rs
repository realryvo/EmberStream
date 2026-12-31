//! Gaming capture workspace: an ember-accent library with playable thumbnail cards.
use super::*;
use crate::game::{self, JobResult};
use base64::Engine;

impl App {
    pub(super) fn poll_game_jobs(&mut self, ctx: &egui::Context, c: &mut Config) {
        let result = self.games.job.as_ref().map(|r| r.try_recv());
        match result {
            Some(Ok(result)) => {
                self.games.job = None;
                self.games.job_label.clear();
                match result {
                    JobResult::Clip(Ok(file)) => {
                        self.games.selected = Some(file);
                        self.games.refresh();
                        self.say("Highlight saved to your library.", GREEN);
                    }
                    JobResult::Import(Ok(file)) => {
                        self.games.selected = Some(file); self.games.refresh();
                        self.say("Video imported into your library.", GREEN);
                    }
                    JobResult::Share(key, Ok(link)) => {
                        c.games.links.insert(key, link.clone());
                        c.save();
                        ctx.copy_text(link);
                        self.say("Share link copied. Paste it into Discord.", GREEN);
                    }
                    JobResult::Revoke(key, Ok(())) => {
                        c.games.links.remove(&key); c.save();
                        self.say("Share link revoked.", GREEN);
                    }
                    JobResult::Clip(Err(e)) | JobResult::Import(Err(e)) | JobResult::Share(_, Err(e)) | JobResult::Revoke(_, Err(e)) => self.say(e, RED),
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.games.job = None; self.games.job_label.clear();
                self.say("Clip task stopped unexpectedly.", RED);
            }
            _ => {}
        }
    }

    pub(super) fn game_workspace(&mut self, ctx: &egui::Context, c: &mut Config) {
        let active_studio_file = self.record.as_ref().map(|_| self.record_file.as_str());
        self.games.library_tick(ctx, c, self.ffmpeg.as_deref(), active_studio_file);
        egui::TopBottomPanel::top("games-top").show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::BAR).inner_margin(egui::Margin::symmetric(14, 7)))
            .show(ctx, |ui| {
                let bar = ui.max_rect().with_max_y(ui.max_rect().top()+34.0);
                let drag = ui.interact(bar, ui.id().with("drag"), Sense::click_and_drag());
                if drag.drag_started() { ctx.send_viewport_cmd(ViewportCommand::StartDrag); }
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if drag.double_clicked() { ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)); }
                ui.horizontal(|ui| {
                    ui.set_min_height(34.0);
                    match theme::traffic_lights(ui) {
                        Some(Light::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
                        Some(Light::Minimize) => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                        Some(Light::Zoom) => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                        None => {}
                    }
                    ui.add_space(8.0);
                    wordmark(ui);
                    ui.separator();
                    ui.label(RichText::new("Gaming").color(DIM).size(13.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.download.is_some() { ui.spinner(); ui.label("Installing FFmpeg…"); }
                        else if self.ffmpeg.is_none() && ui.button("Install FFmpeg").clicked() { self.install_ffmpeg(); }
                        if ui.button("Sharing settings").clicked() { self.games.share_open = true; }
                        if ui.button("Manage games").clicked() {
                            self.games.watch_windows = win::game_windows();
                            self.games.games_open = true;
                        }
                    });
                });
            });
        self.rail(ctx);
        // Keep capture and storage controls in a compact inspector, independent of the library.
        egui::SidePanel::right("games-inspector").exact_width(300.0).resizable(false)
            .frame(egui::Frame::new().fill(theme::BAR).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    heading(ui, "CAPTURE CONTROL");
                    ui.add_space(5.0);
                    theme::card().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Auto record games").size(15.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                theme::toggle(ui, &mut c.games.enabled);
                            });
                        });
                        ui.add_space(4.0);
                        caption(ui, "Starts when a recognized game is in the foreground. Only the game window is recorded.", DIM);
                        ui.separator();
                        let rec = self.games.recording().map(|(w, elapsed, stopping)| (w.title.clone(), elapsed, stopping));
                        if let Some((title, elapsed, stopping)) = rec {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("●").color(RED).size(16.0));
                                ui.label(RichText::new(if stopping { "SAVING SESSION" } else { "RECORDING" }).strong().color(RED));
                            });
                            ui.add(egui::Label::new(RichText::new(title).strong()).wrap());
                            ui.label(RichText::new(game::duration_text(elapsed.as_secs_f64())).monospace().size(24.0));
                            let sound = self.games.current_audio();
                            if !sound.is_empty() { caption(ui, &sound, YELLOW); }
                            if ui.add_enabled(!stopping, egui::Button::new("Stop & save session").min_size(vec2(ui.available_width(), 32.0))).clicked() {
                                self.games.stop();
                            }
                        } else {
                            let color = if c.games.enabled { GREEN } else { DIM };
                            ui.horizontal(|ui| { ui.label(RichText::new("●").color(color)); ui.label(RichText::new(&self.games.status).color(color).size(12.0)); });
                        }
                    });
                    ui.add_space(14.0);
                    heading(ui, "RECORDING QUALITY");
                    let active = self.games.active();
                    ui.add_enabled_ui(!active, |ui| {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut c.games.height, 720, "720p");
                            ui.selectable_value(&mut c.games.height, 1080, "1080p");
                            ui.separator();
                            ui.selectable_value(&mut c.games.fps, 30, "30 fps");
                            ui.selectable_value(&mut c.games.fps, 60, "60 fps");
                        });
                        ui.checkbox(&mut c.games.capture_audio, "Record game audio");
                        caption(ui, "Microphone and other apps are excluded.", DIM);
                    });
                    ui.separator();
                    heading(ui, "LOCAL STORAGE");
                    let limit = c.games.max_gib.clamp(1,500) as f32;
                    ui.add(egui::ProgressBar::new((self.games.usage as f64 / (limit as f64 * 1024.0_f64.powi(3))).clamp(0.0,1.0) as f32)
                        .fill(ACCENT).text(format!("{} / {} GB", game::size_text(self.games.usage), limit)));
                    ui.add(egui::Slider::new(&mut c.games.max_gib, 1..=200).text("GB limit"));
                    ui.add(egui::Slider::new(&mut c.games.max_minutes, 5..=240).text("Max session (min)"));
                    caption(ui, "At either limit, recording stops. No old videos are automatically deleted.", DIM);
                    let dir = c.games.folder(&c.record_dir);
                    caption(ui, &dir.display().to_string(), DIM);
                    ui.horizontal(|ui| {
                        if ui.button("Open folder").clicked() {
                            let _ = std::fs::create_dir_all(&dir);
                            win::open_url(&dir.to_string_lossy());
                        }
                        if ui.add_enabled(!active, egui::Button::new("Change…")).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                c.games.folder = p.to_string_lossy().into_owned(); self.games.refresh();
                            }
                        }
                    });
                    if !self.games.job_label.is_empty() {
                        ui.separator();
                        ui.horizontal(|ui| { ui.spinner(); ui.label(&self.games.job_label); });
                    }
                    ui.separator();
                    heading(ui, "SHARING");
                    if let Ok(base) = game::checked_base(&c.games.share_base) {
                        caption(ui, &base, GREEN);
                    } else { caption(ui, "Local only · no server connected", DIM); }
                    caption(ui, "Clips are uploaded only after you choose Share.", DIM);
                    if ui.button("Configure sharing").clicked() { self.games.share_open = true; }
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::same(22))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Your captures").size(29.0).strong().color(TEXT));
                    ui.label(RichText::new(format!("{} videos  ·  {} gaming", self.games.items.len(), self.games.items.iter().filter(|i| i.gaming).count())).size(13.0).color(DIM));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh").clicked() { self.games.refresh(); }
                    if ui.add_enabled(self.games.job.is_none(), egui::Button::new("Import video")).clicked() {
                        if let Some(file) = rfd::FileDialog::new().add_filter("Video", &["mp4","mkv","mov","webm","avi","m4v"]).pick_file() {
                            self.games.import_video(file, c.games.folder(&c.record_dir));
                        }
                    }
                });
            });
            ui.add_space(15.0);
            ui.horizontal(|ui| {
                for (index, label) in ["All videos", "Game sessions", "Studio recordings", "Shared"].iter().enumerate() {
                    ui.selectable_value(&mut self.games.filter, index, *label);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.games.search).hint_text("Search videos…").desired_width(170.0));
                });
            });
            ui.add_space(12.0);
            let query = self.games.search.trim().to_lowercase();
            let items: Vec<_> = self.games.items.iter().filter(|i| {
                let filter = match self.games.filter {
                    1 => i.gaming, 2 => !i.gaming, 3 => c.games.links.contains_key(&i.key()), _ => true,
                };
                filter && (query.is_empty() || i.path.to_string_lossy().to_lowercase().contains(&query))
            }).cloned().collect();
            if items.is_empty() {
                ui.add_space(64.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("No captures yet").size(24.0).strong());
                    ui.add_space(6.0);
                    caption(ui, if self.games.items.is_empty() { "Enable auto record, then open a recognized game. Your saved sessions will appear here." } else { "No videos match your search or filter." }, DIM);
                    ui.add_space(12.0);
                    if self.games.items.is_empty() && ui.button("Choose recognized games").clicked() {
                        self.games.watch_windows = win::game_windows(); self.games.games_open = true;
                    }
                });
            } else {
                // Adaptive, equal-width cards; thumbnail aspect ratio and action row stay aligned.
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let gap = 12.0;
                    let columns = ((ui.available_width() + gap) / (230.0 + gap)).floor().max(1.0).min(4.0) as usize;
                    let width = (ui.available_width() - gap * (columns.saturating_sub(1) as f32)) / columns as f32;
                    for row in items.chunks(columns) {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for item in row {
                                ui.push_id(&item.path, |ui| {
                                    self.capture_card(ui, c, item, width, ctx);
                                });
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
            }
        });
        self.game_dialogs(ctx, c);
    }

    fn capture_card(&mut self, ui: &mut egui::Ui, c: &mut Config, item: &game::Item, width: f32, ctx: &egui::Context) {
        let selected = self.games.selected.as_ref() == Some(&item.path);
        let border = if selected { ACCENT } else { theme::LINE };
        egui::Frame::new().fill(theme::PANEL).corner_radius(10).stroke(Stroke::new(1.0_f32, border)).inner_margin(egui::Margin::same(9))
            .show(ui, |ui| {
                let w = (width - 20.0).max(140.0);
                ui.set_width(w); ui.set_max_width(w);
                let (rect, response) = ui.allocate_exact_size(vec2(w, w * 9.0 / 16.0), Sense::click());
                ui.painter().rect_filled(rect, 6, Color32::from_rgb(35, 34, 43));
                if let Some((_, _, Some(texture))) = self.games.metadata.get(&item.path) {
                    ui.painter().image(texture.id(), rect, Rect::from_min_max(pos2(0.0,0.0),pos2(1.0,1.0)), Color32::WHITE);
                }
                let center = rect.center();
                ui.painter().circle_filled(center, 21.0, Color32::from_black_alpha(155));
                ui.painter().add(egui::Shape::convex_polygon(vec![center+vec2(-5.0,-9.0),center+vec2(10.0,0.0),center+vec2(-5.0,9.0)], Color32::WHITE, Stroke::NONE));
                if let Some((_, Some(duration), _)) = self.games.metadata.get(&item.path) {
                    let text = game::duration_text(*duration);
                    let badge = Rect::from_min_size(rect.right_bottom()-vec2(57.0,24.0),vec2(52.0,20.0));
                    ui.painter().rect_filled(badge, 4,Color32::from_black_alpha(210));
                    ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER,text,egui::FontId::proportional(12.0),Color32::WHITE);
                }
                if response.on_hover_text("Play in your video player").clicked() {
                    self.games.selected = Some(item.path.clone());
                    win::open_url(&item.path.to_string_lossy());
                }
                ui.add_space(4.0);
                let type_label = if item.recovered { "Recovered" } else if item.gaming { "Gaming" } else { "Studio" };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(type_label).color(if item.recovered { YELLOW } else { ACCENT }).size(11.5).strong());
                    if c.games.links.contains_key(&item.key()) { ui.label(RichText::new("• Shared").size(11.5).color(GREEN)); }
                });
                ui.add(egui::Label::new(RichText::new(item.name()).strong().size(15.0)).truncate()).on_hover_text(item.path.display().to_string());
                ui.label(RichText::new(game::size_text(item.bytes)).size(12.0).color(DIM));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let available = self.ffmpeg.is_some();
                    let idle = self.games.job.is_none();
                    if ui.add_enabled(available && !self.busy(), egui::Button::new("Edit")).clicked() {
                        if let Some(ff) = self.ffmpeg.clone() {
                            self.open_editor(ctx);
                            if let Some(ed) = self.editor.as_mut() { ed.import(&ff, vec![item.key()]); }
                        }
                    }
                    ui.add_enabled_ui(available && idle, |ui| {
                        ui.menu_button("Highlight", |ui| {
                            for secs in [30,60,120] {
                                if ui.button(format!("Last {secs} seconds")).clicked() {
                                    if let Some(ff) = self.ffmpeg.as_deref() {
                                        self.games.make_clip(ff, &item.path, &c.games.folder(&c.record_dir), secs);
                                    }
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    if let Some(link) = c.games.links.get(&item.key()) {
                        if ui.button("Copy link").clicked() { ctx.copy_text(link.clone()); self.say("Link copied — paste in Discord.", GREEN); }
                        if ui.add_enabled(idle, egui::Button::new("Revoke")).clicked() { self.games.pending_revoke = Some(item.key()); }
                    } else if ui.add_enabled(idle && available, egui::Button::new(RichText::new("Share").color(ACCENT))).clicked() {
                        self.games.pending_share = Some(item.path.clone());
                        if game::checked_base(&c.games.share_base).is_err() || self.games.token.trim().is_empty() { self.games.share_open = true; }
                    }
                });
            });
    }

    fn game_dialogs(&mut self, ctx: &egui::Context, c: &mut Config) {
        if self.games.games_open {
            let mut open = true;
            egui::Window::new("Recognized games").open(&mut open).default_width(490.0).collapsible(false)
                .frame(theme::glass()).anchor(egui::Align2::CENTER_CENTER, [0.0,0.0]).show(ctx, |ui| {
                    caption(ui, "Only these exact executables trigger automatic recording. Add a running game or enter its .exe name.", DIM);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.games.watch_input).hint_text("Game.exe").desired_width(280.0));
                        if ui.button("Add").clicked() {
                            c.games.add_game(&self.games.watch_input); self.games.watch_input.clear();
                        }
                    });
                    ui.horizontal(|ui| {
                        heading(ui,"RUNNING WINDOWS");
                        if ui.button("Refresh").clicked() { self.games.watch_windows = win::game_windows(); }
                    });
                    egui::ScrollArea::vertical().id_salt("windows").max_height(150.0).show(ui, |ui| {
                        for w in &self.games.watch_windows {
                            let matched = c.games.matches(&w.exe);
                            ui.horizontal(|ui| {
                                if ui.add_enabled(!matched, egui::Button::new(if matched { "Added" } else { "+ Add" })).clicked() { c.games.add_game(&w.exe); }
                                ui.add(egui::Label::new(format!("{} · {}",w.exe,w.title)).truncate());
                            });
                        }
                    });
                    ui.separator(); heading(ui,"WATCHLIST");
                    let mut remove = None;
                    egui::ScrollArea::vertical().id_salt("watch").max_height(190.0).show(ui, |ui| {
                        for (i, exe) in c.games.games.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                ui.horizontal(|ui| { if ui.small_button("×").clicked() { remove = Some(i); } ui.label(exe); });
                            });
                        }
                    });
                    if let Some(i) = remove { c.games.games.remove(i); }
                });
            self.games.games_open = open;
        }
        if self.games.share_open {
            let mut open = true;
            egui::Window::new("Clip sharing").open(&mut open).default_width(480.0).collapsible(false)
                .frame(theme::glass()).anchor(egui::Align2::CENTER_CENTER,[0.0,0.0]).show(ctx, |ui| {
                    ui.label(RichText::new("Connect your own clip server").size(18.0).strong());
                    caption(ui, "Deploy the repository’s share-server behind HTTPS. Links are unlisted, but anyone who has one can watch the video.", DIM);
                    ui.label("Server URL");
                    ui.add(egui::TextEdit::singleline(&mut c.games.share_base).hint_text("https://clips.example.com").desired_width(420.0));
                    ui.label("Upload token");
                    ui.add(egui::TextEdit::singleline(&mut self.games.token).password(true).desired_width(420.0));
                    if ui.button("Save connection").clicked() {
                        match game::checked_base(&c.games.share_base) {
                            Ok(base) if !self.games.token.trim().is_empty() => {
                                if let Some(encrypted) = win::protect(self.games.token.as_bytes()) {
                                    c.games.share_base = base; c.games.share_secret = base64::engine::general_purpose::STANDARD.encode(encrypted);
                                    c.save(); self.say("Sharing settings saved on this Windows account.", GREEN);
                                } else { self.say("Could not encrypt the token; it will remain in memory only.", YELLOW); }
                            }
                            Ok(_) => self.say("Enter your upload token.", YELLOW),
                            Err(e) => self.say(e, RED),
                        }
                    }
                    caption(ui,"No server is bundled or contacted automatically. Public HTTPS and Discord's own media limits determine inline playback.",DIM);
                });
            self.games.share_open = open;
        }
        if !self.games.share_open {
            if let Some(path) = self.games.pending_share.clone() {
                let mut open = true; let mut cancel = false;
                egui::Window::new("Share this video?").open(&mut open).collapsible(false).resizable(false)
                    .frame(theme::glass()).anchor(egui::Align2::CENTER_CENTER,[0.0,0.0]).show(ctx, |ui| {
                        ui.label(RichText::new(game::clip_name(&path)).size(16.0).strong());
                        caption(ui,"This will upload a browser-compatible MP4 to your configured server. Anyone with the resulting link can watch it.", YELLOW);
                        caption(ui,&c.games.share_base,DIM);
                        ui.horizontal(|ui| {
                            if ui.button("Cancel").clicked() { cancel = true; }
                            let ready = game::checked_base(&c.games.share_base).is_ok() && !self.games.token.trim().is_empty() && self.games.job.is_none();
                            if ui.add_enabled(ready && self.ffmpeg.is_some(),egui::Button::new("Upload & copy link").fill(ACCENT)).clicked() {
                                if let Some(ff) = self.ffmpeg.as_deref() { self.games.start_share(ff, &path, &c.games); }
                                cancel = true;
                            }
                            if !ready && ui.button("Configure").clicked() { self.games.share_open = true; }
                        });
                    });
                if !open || cancel { self.games.pending_share = None; }
            }
        }
        if let Some(key) = self.games.pending_revoke.clone() {
            let mut open = true; let mut done = false;
            egui::Window::new("Revoke share link?").open(&mut open).collapsible(false).resizable(false)
                .frame(theme::glass()).anchor(egui::Align2::CENTER_CENTER,[0.0,0.0]).show(ctx, |ui| {
                    caption(ui,"The server copy will be removed. Your local video stays safe; previously downloaded or cached copies may remain.",YELLOW);
                    ui.horizontal(|ui| { if ui.button("Cancel").clicked() { done = true; } if ui.button("Revoke").clicked() { self.games.start_revoke(key.clone(), &c.games); done = true; } });
                });
            if !open || done { self.games.pending_revoke = None; }
        }
    }
}
