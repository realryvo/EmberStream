#![windows_subsystem = "windows"]
//! Native setup front end. The embedded, silent NSIS backend retains the existing
//! per-user installation, shortcuts and uninstall behavior. No web runtime or download.
#[allow(dead_code)]
#[path = "../src/theme.rs"]
mod theme;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, Ui,
    ViewportCommand,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};
use theme::{ACCENT, BG, DIM, LINE, PANEL, TEXT};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/setup-payload.exe"));
const EXPECTED: Option<&str> = option_env!("EMBERSTREAM_APP_SHA256");
#[cfg(windows)]
const SOUND: &[u8] = include_bytes!("soundtrack.wav");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Welcome,
    Options,
    Installing,
    Success,
    Error,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Preparing,
    Installing,
    Verifying,
}
impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing installer",
            Self::Installing => "Installing files and shortcuts",
            Self::Verifying => "Verifying installed application",
        }
    }
    fn index(self) -> usize {
        match self {
            Self::Preparing => 0,
            Self::Installing => 1,
            Self::Verifying => 2,
        }
    }
}
#[derive(Debug)]
enum Event {
    Stage(Stage),
    Done(Result<PathBuf, String>),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
#[cfg(windows)]
fn installed_folder() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut buf = [0u16; 32768];
    let mut size = (buf.len() * 2) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Software\\EmberStream").as_ptr(),
            wide("Folder").as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if result != 0 || size < 2 {
        return None;
    }
    let n = (size as usize / 2).min(buf.len());
    let val = String::from_utf16_lossy(&buf[..n.saturating_sub(1)]);
    path_from_text(&val).ok()
}
#[cfg(not(windows))]
fn installed_folder() -> Option<PathBuf> {
    None
}
fn default_folder() -> PathBuf {
    installed_folder()
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|p| PathBuf::from(p).join("Programs").join("EmberStream"))
        })
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|p| {
                PathBuf::from(p)
                    .join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("EmberStream")
            })
        })
        .unwrap_or_default()
}

// /D is NSIS's final raw argument: reject quotes and controls. Do not accept a drive root.
fn path_from_text(value: &str) -> Result<PathBuf, String> {
    let value = value.trim();
    let p = PathBuf::from(value);
    if value.is_empty()
        || value.chars().any(|c| c == '"' || c.is_control())
        || !p.is_absolute()
        || p.file_name().is_none()
    {
        return Err(
            "Choose a full installation folder, such as a folder under LocalAppData.".into(),
        );
    }
    if p.components().any(|x| {
        matches!(
            x,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err("Choose a folder without relative path components.".into());
    }
    Ok(p)
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
fn verified_exe(folder: &Path, expected: &str) -> Result<PathBuf, String> {
    let path = folder.join("EmberStream.exe");
    let actual = sha256_file(&path)
        .map_err(|e| format!("Could not verify the installed application ({e})."))?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(
            "Installed application did not match this setup build. Close EmberStream and retry."
                .into(),
        );
    }
    Ok(path)
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self, String> {
        for _ in 0..8 {
            let mut nonce = [0u8; 16];
            getrandom::getrandom(&mut nonce)
                .map_err(|e| format!("Could not prepare installer ({e})."))?;
            let name: String = nonce.iter().map(|x| format!("{x:02x}")).collect();
            let path = std::env::temp_dir().join(format!("EmberStreamSetup-{name}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Could not create a temporary folder ({e}).")),
            }
        }
        Err("Could not create a unique temporary folder.".into())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install(folder: PathBuf, desktop: bool, tx: &mpsc::Sender<Event>) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let expected = EXPECTED
            .filter(|s| s.len() == 64)
            .ok_or("This preview build has no application payload.")?;
        if !PAYLOAD.starts_with(b"MZ") {
            return Err("The embedded installation payload is missing or damaged.".into());
        }
        let _ = tx.send(Event::Stage(Stage::Preparing));
        let scratch = Scratch::new()?;
        let engine = scratch.0.join("EmberStream-install.exe");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&engine)
            .map_err(|e| e.to_string())?;
        file.write_all(PAYLOAD)
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Could not unpack setup ({e})."))?;
        drop(file);
        let _ = tx.send(Event::Stage(Stage::Installing));
        let mut cmd = std::process::Command::new(&engine);
        cmd.arg("/S");
        if !desktop {
            cmd.arg("/NO_DESKTOP");
        }
        cmd.raw_arg(format!("/D={}", folder.display())); // final argument, without quotes per NSIS
        let exit = cmd
            .status()
            .map_err(|e| format!("Could not start the install engine ({e})."))?;
        if !exit.success() {
            return Err(format!(
                "Installation did not complete (code {}). Close EmberStream and try again.",
                exit.code().unwrap_or(-1)
            ));
        }
        let _ = tx.send(Event::Stage(Stage::Verifying));
        verified_exe(&folder, expected)
    }
    #[cfg(not(windows))]
    {
        let _ = (folder, desktop, tx);
        Err("Installation is available on Windows only.".into())
    }
}

struct Soundtrack {
    playing: bool,
    available: bool,
}
impl Soundtrack {
    fn new() -> Self {
        let mut s = Self {
            playing: false,
            available: true,
        };
        s.set(true);
        s
    }
    fn set(&mut self, on: bool) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Media::Audio::{
                PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY, SND_NODEFAULT,
            };
            // The WAV is held in static memory until process exit. PlaySound needs an
            // aligned pointer; the allocation is intentionally aligned via a u16 vector.
            static MUSIC: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
            let bytes = MUSIC.get_or_init(|| {
                SOUND
                    .chunks(2)
                    .map(|b| u16::from_le_bytes([b[0], *b.get(1).unwrap_or(&0)]))
                    .collect()
            });
            if on {
                self.available = unsafe {
                    PlaySoundW(
                        bytes.as_ptr(),
                        std::ptr::null_mut(),
                        SND_ASYNC | SND_LOOP | SND_MEMORY | SND_NODEFAULT,
                    )
                } != 0;
                self.playing = self.available;
            } else {
                unsafe {
                    PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
                }
                self.playing = false;
            }
        }
        #[cfg(not(windows))]
        {
            let _ = on;
            self.available = false;
            self.playing = false;
        }
    }
}
impl Drop for Soundtrack {
    fn drop(&mut self) {
        self.set(false);
    }
}

struct Setup {
    page: Page,
    stage: Stage,
    since: Instant,
    started: Instant,
    folder: String,
    desktop: bool,
    soundtrack: Soundtrack,
    events: Option<mpsc::Receiver<Event>>,
    error: String,
    installed: Option<PathBuf>,
}
impl Setup {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        Self {
            page: Page::Welcome,
            stage: Stage::Preparing,
            since: Instant::now(),
            started: Instant::now(),
            folder: default_folder().to_string_lossy().into_owned(),
            desktop: true,
            soundtrack: Soundtrack::new(),
            events: None,
            error: String::new(),
            installed: None,
        }
    }
    fn go(&mut self, page: Page) {
        self.page = page;
        self.since = Instant::now();
        self.error.clear();
    }
    fn begin(&mut self) {
        let folder = match path_from_text(&self.folder) {
            Ok(p) => p,
            Err(e) => {
                self.error = e;
                return;
            }
        };
        self.go(Page::Installing);
        self.stage = Stage::Preparing;
        let (tx, rx) = mpsc::channel();
        self.events = Some(rx);
        let desktop = self.desktop;
        std::thread::spawn(move || {
            let result = install(folder, desktop, &tx);
            let _ = tx.send(Event::Done(result));
        });
    }
    fn poll(&mut self) {
        let mut result = None;
        if let Some(rx) = &self.events {
            loop {
                match rx.try_recv() {
                    Ok(Event::Stage(stage)) => {
                        self.stage = stage;
                    }
                    Ok(Event::Done(done)) => {
                        result = Some(done);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        result = Some(Err("Installation worker stopped unexpectedly.".into()));
                        break;
                    }
                }
            }
        }
        if let Some(done) = result {
            self.events = None;
            match done {
                Ok(p) => {
                    self.installed = Some(p);
                    self.go(Page::Success);
                }
                Err(e) => {
                    self.go(Page::Error);
                    self.error = e;
                }
            }
        }
    }
    fn launch(&mut self, ctx: &egui::Context) {
        if let Some(path) = &self.installed {
            match std::process::Command::new(path).spawn() {
                Ok(_) => {
                    self.soundtrack.set(false);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Err(e) => {
                    self.error =
                        format!("Could not open EmberStream ({e}). Open it from the Start menu.")
                }
            }
        }
    }
    fn close(&mut self, ctx: &egui::Context) {
        if self.page == Page::Installing {
            return;
        }
        self.soundtrack.set(false);
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
    fn page_ui(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let title = |ui: &mut Ui, s: &str| {
            ui.label(RichText::new(s).size(30.0).strong().color(TEXT));
        };
        let desc = |ui: &mut Ui, s: &str| {
            ui.add(egui::Label::new(RichText::new(s).size(14.0).color(DIM)).wrap());
        };
        match self.page {
            Page::Welcome => {
                title(ui, "Studio starts here.");
                ui.add_space(10.0);
                desc(ui, "Capture your gameplay, edit your favourite moments and go live. Get EmberStream ready in a few clicks.");
                ui.add_space(24.0);
                for (name, body, icon) in [
                    (
                        "Record & stream",
                        "Your moments, in high quality.",
                        "record",
                    ),
                    (
                        "Gaming captures",
                        "Automatically save your sessions.",
                        "game",
                    ),
                    ("Edit & share", "Turn recordings into clips.", "edit"),
                ] {
                    feature(ui, width, name, body, icon);
                    ui.add_space(8.0);
                }
            }
            Page::Options => {
                title(ui, "Make it yours.");
                ui.add_space(8.0);
                desc(ui, "Choose where EmberStream will live on this PC.");
                ui.add_space(22.0);
                ui.label(RichText::new("Install location").size(13.0).strong());
                ui.horizontal(|ui| {
                    ui.add_sized(
                        vec2((width - 82.0).max(100.0), 36.0),
                        egui::TextEdit::singleline(&mut self.folder)
                            .font(FontId::proportional(13.0))
                            .hint_text("Installation folder"),
                    );
                    if ui
                        .add_sized(vec2(74.0, 36.0), egui::Button::new("Browse…"))
                        .clicked()
                    {
                        #[cfg(windows)]
                        if let Some(path) = rfd::FileDialog::new()
                            .set_directory(&self.folder)
                            .pick_folder()
                        {
                            self.folder = path.to_string_lossy().into_owned();
                            self.error.clear();
                        }
                    }
                });
                ui.add_space(18.0);
                ui.checkbox(&mut self.desktop, "Create a desktop shortcut");
                ui.add_space(9.0);
                desc(ui, "A Start menu shortcut is always created. Settings, recordings and projects are kept when updating.");
                ui.add_space(14.0);
                desc(ui, "Save and close active recordings before installing.");
            }
            Page::Installing => {
                title(ui, "Setting things up.");
                ui.add_space(8.0);
                desc(
                    ui,
                    "Please keep this window open until installation finishes.",
                );
                ui.add_space(26.0);
                let (rect, _) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 4, Color32::from_rgb(44, 44, 48));
                let phase = (self.started.elapsed().as_secs_f32() * 0.8).fract();
                let span = rect.width() * 0.34;
                let x = rect.left()
                    + (rect.width() - span) * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos());
                ui.painter().rect_filled(
                    Rect::from_min_size(pos2(x, rect.top()), vec2(span, rect.height())),
                    4,
                    ACCENT,
                );
                ui.add_space(12.0);
                for s in [Stage::Preparing, Stage::Installing, Stage::Verifying] {
                    let done = s.index() < self.stage.index();
                    let active = s == self.stage;
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                        let c = r.center();
                        if done {
                            check(ui.painter(), c, 8.0, theme::GREEN);
                        } else if active {
                            ui.painter()
                                .circle_stroke(c, 7.0, Stroke::new(2.0_f32, ACCENT));
                            ui.painter().circle_filled(c, 3.0, ACCENT);
                        } else {
                            ui.painter()
                                .circle_stroke(c, 6.0, Stroke::new(1.5_f32, LINE));
                        }
                        ui.label(
                            RichText::new(s.label())
                                .size(14.0)
                                .color(if done || active { TEXT } else { DIM }),
                        );
                    });
                    ui.add_space(8.0);
                }
            }
            Page::Success => {
                title(ui, "You're ready.");
                ui.add_space(10.0);
                desc(
                    ui,
                    "EmberStream is installed and ready to capture your next big moment.",
                );
                ui.add_space(25.0);
                feature(
                    ui,
                    width,
                    "EmberStream installed",
                    &format!("Version {VERSION} · verified"),
                    "check",
                );
                ui.add_space(18.0);
                desc(
                    ui,
                    "Launch EmberStream now or open it later from the Start menu.",
                );
            }
            Page::Error => {
                title(ui, "Setup needs attention.");
                ui.add_space(12.0);
                desc(
                    ui,
                    "Installation could not be confirmed. Your recordings and settings are kept.",
                );
                ui.add_space(20.0);
            }
        }
        if !self.error.is_empty() {
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(RichText::new(&self.error).size(12.5).color(theme::RED)).wrap(),
            );
        }
    }
    fn footer(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (label, enabled) = match self.page {
                Page::Welcome => ("Get started", true),
                Page::Options => ("Install EmberStream", true),
                Page::Installing => ("Installing…", false),
                Page::Success => ("Launch EmberStream", true),
                Page::Error => ("Try again", true),
            };
            let btn = egui::Button::new(
                RichText::new(label)
                    .size(14.0)
                    .strong()
                    .color(theme::ON_ACCENT),
            )
            .fill(ACCENT)
            .corner_radius(9)
            .min_size(vec2(176.0, 40.0));
            if ui.add_enabled(enabled, btn).clicked() {
                match self.page {
                    Page::Welcome => self.go(Page::Options),
                    Page::Options => self.begin(),
                    Page::Success => self.launch(ctx),
                    Page::Error => self.go(Page::Options),
                    _ => {}
                }
            }
            let second = match self.page {
                Page::Options => Some("Back"),
                Page::Success => Some("Done"),
                Page::Error => Some("Close"),
                Page::Welcome => Some("Cancel"),
                Page::Installing => None,
            };
            if let Some(label) = second {
                if ui
                    .add(egui::Button::new(label).min_size(vec2(84.0, 40.0)))
                    .clicked()
                {
                    if self.page == Page::Options {
                        self.go(Page::Welcome);
                    } else {
                        self.close(ctx);
                    }
                }
            }
        });
    }
}
fn check(p: &egui::Painter, c: egui::Pos2, size: f32, col: Color32) {
    p.line_segment(
        [
            c + vec2(-size * 0.58, 0.0),
            c + vec2(-size * 0.12, size * 0.45),
        ],
        Stroke::new(2.5_f32, col),
    );
    p.line_segment(
        [
            c + vec2(-size * 0.12, size * 0.45),
            c + vec2(size * 0.69, -size * 0.52),
        ],
        Stroke::new(2.5_f32, col),
    );
}
fn feature(ui: &mut Ui, width: f32, title: &str, body: &str, icon: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(width, 58.0), Sense::hover());
    let p = ui.painter();
    p.rect(
        r,
        9,
        PANEL,
        Stroke::new(1.0_f32, LINE),
        egui::StrokeKind::Inside,
    );
    let c = r.left_center() + vec2(27.0, 0.0);
    p.rect_filled(
        Rect::from_center_size(c, vec2(34.0, 34.0)),
        8,
        Color32::from_rgb(64, 37, 30),
    );
    match icon {
        "record" => {
            p.circle_stroke(c, 9.0, Stroke::new(2.0_f32, ACCENT));
            p.circle_filled(c, 4.0, ACCENT);
        }
        "game" => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(20.0, 12.0)),
                4,
                Stroke::new(1.8_f32, ACCENT),
                egui::StrokeKind::Inside,
            );
            p.line_segment(
                [c - vec2(5.0, 3.0), c - vec2(5.0, -3.0)],
                Stroke::new(1.8_f32, ACCENT),
            );
            p.line_segment(
                [c - vec2(8.0, 0.0), c - vec2(2.0, 0.0)],
                Stroke::new(1.8_f32, ACCENT),
            );
            p.circle_filled(c + vec2(5.0, 0.0), 2.0, ACCENT);
        }
        "check" => check(p, c, 10.0, theme::GREEN),
        _ => {
            for i in 0..3 {
                p.line_segment(
                    [
                        c + vec2(-9.0, -7.0 + i as f32 * 7.0),
                        c + vec2(9.0, -7.0 + i as f32 * 7.0),
                    ],
                    Stroke::new(1.8_f32, ACCENT),
                );
                p.circle_filled(
                    c + vec2(-5.0 + i as f32 * 5.0, -7.0 + i as f32 * 7.0),
                    3.0,
                    ACCENT,
                );
            }
        }
    }
    p.text(
        r.left_top() + vec2(53.0, 12.0),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(14.0),
        TEXT,
    );
    p.text(
        r.left_top() + vec2(53.0, 32.0),
        Align2::LEFT_TOP,
        body,
        FontId::proportional(11.5),
        DIM,
    );
}
fn hero(p: &egui::Painter, r: Rect, t: f32, page: Page) {
    p.rect_filled(r, 0, Color32::from_rgb(24, 21, 23));
    let c = r.center() - vec2(0.0, 26.0);
    let scale = (r.width().min(r.height()) / 300.0).clamp(0.65, 1.4);
    let bob = (t * 1.7).sin() * 4.0;
    // Smooth warm radial light behind the orbit animation. Keep it dark enough for the wordmark.
    let base = Color32::from_rgb(24, 21, 23);
    let core = Color32::from_rgb(112, 44, 28);
    for i in (0..64).rev() {
        let radius = (50.0 + i as f32 * 1.95) * scale;
        let level = (1.0 - i as f32 / 64.0).powf(2.0);
        p.circle_filled(c, radius, base.lerp_to_gamma(core, level));
    }
    for i in 0..3 {
        let radius = (70.0 + i as f32 * 32.0) * scale;
        p.circle_stroke(
            c,
            radius,
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 113, 67, 35 + i as u8 * 7),
            ),
        );
        let a = t * (0.36 + i as f32 * 0.13) + i as f32 * 2.1;
        let at = c + vec2(a.cos(), a.sin()) * radius;
        p.circle_filled(at, 3.0, ACCENT);
    }
    for i in 0..18 {
        let f = i as f32;
        let phase = (t * (0.035 + (i % 4) as f32 * 0.008) + f * 0.173).fract();
        let x =
            r.left() + r.width() * (0.12 + (f * 0.619).fract() * 0.76) + (t * 0.9 + f).sin() * 9.0;
        let y = r.bottom() - phase * r.height();
        let a = (std::f32::consts::PI * phase).sin().max(0.0);
        p.circle_filled(
            pos2(x, y),
            1.0 + ((i % 3) as f32) * 0.6,
            Color32::from_rgba_unmultiplied(255, 117, 56, (a * 95.0) as u8),
        );
    }
    let logo = c + vec2(0.0, bob);
    let size = 88.0 * scale;
    p.rect_filled(
        Rect::from_center_size(logo, vec2(size, size)),
        (size * 0.24) as u8,
        ACCENT,
    );
    if page == Page::Success {
        check(p, logo, 25.0 * scale, Color32::WHITE);
    } else {
        p.circle_filled(logo, size * 0.28, Color32::WHITE);
        p.circle_filled(logo, size * 0.205, ACCENT);
        p.circle_filled(logo, size * 0.119, Color32::WHITE);
    }
    p.text(
        pos2(r.center().x, c.y + size * 0.5 + 44.0),
        Align2::CENTER_CENTER,
        "EmberStream",
        FontId::proportional(25.0),
        TEXT,
    );
    p.text(
        pos2(r.center().x, c.y + size * 0.5 + 71.0),
        Align2::CENTER_CENTER,
        "CAPTURE  •  CREATE  •  SHARE",
        FontId::proportional(10.5),
        DIM,
    );
    p.text(
        r.center_bottom() - vec2(0.0, 22.0),
        Align2::CENTER_CENTER,
        format!("WINDOWS SETUP  /  {VERSION}"),
        FontId::proportional(11.5),
        DIM,
    );
}
impl Setup {
    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        if ctx.input(|i| i.viewport().close_requested()) && self.page == Page::Installing {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                let top = Rect::from_min_size(r.min, vec2(r.width(), 42.0));
                let p = ui.painter();
                p.rect_filled(top, 0, theme::BAR);
                p.line_segment(
                    [top.left_bottom(), top.right_bottom()],
                    Stroke::new(1.0_f32, LINE),
                );
                let left =
                    Rect::from_min_max(top.min + vec2(14.0, 0.0), top.min + vec2(210.0, 42.0));
                let mut bar = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(left)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                bar.add_space(2.0);
                let (mark, _) = bar.allocate_exact_size(vec2(17.0, 17.0), Sense::hover());
                bar.painter().rect_filled(mark, 5, ACCENT);
                bar.painter().circle_stroke(
                    mark.center(),
                    4.7,
                    Stroke::new(1.4_f32, Color32::WHITE),
                );
                bar.label(RichText::new("EmberStream Setup").size(13.0).strong());
                let drag = Rect::from_min_max(
                    pos2(left.right(), top.top()),
                    pos2(top.right() - 210.0, top.bottom()),
                );
                if ui
                    .interact(drag, ui.id().with("drag"), Sense::drag())
                    .drag_started()
                {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                let mut tools = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_max(
                            pos2(top.right() - 214.0, top.top() + 4.0),
                            top.right_bottom() - vec2(7.0, 4.0),
                        ))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                if tools
                    .add_enabled(
                        self.page != Page::Installing,
                        egui::Button::new("×").min_size(vec2(30.0, 30.0)),
                    )
                    .clicked()
                {
                    self.close(ctx);
                }
                if tools
                    .add(egui::Button::new("–").min_size(vec2(30.0, 30.0)))
                    .clicked()
                {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }
                if tools
                    .add_enabled(
                        self.soundtrack.available,
                        egui::Button::new(if self.soundtrack.playing {
                            "Music on"
                        } else {
                            "Music off"
                        })
                        .min_size(vec2(92.0, 29.0)),
                    )
                    .clicked()
                {
                    self.soundtrack.set(!self.soundtrack.playing);
                }
                let body = Rect::from_min_max(pos2(r.left(), top.bottom()), r.right_bottom());
                let split = body.left() + body.width() * 0.39;
                let art = Rect::from_min_max(body.min, pos2(split, body.bottom()));
                hero(
                    &ui.painter().with_clip_rect(art),
                    art,
                    self.started.elapsed().as_secs_f32(),
                    self.page,
                );
                ui.painter().line_segment(
                    [pos2(split, body.top()), pos2(split, body.bottom())],
                    Stroke::new(1.0_f32, LINE),
                );
                let right = Rect::from_min_max(
                    pos2(split + 27.0, body.top() + 27.0),
                    body.right_bottom() - vec2(27.0, 20.0),
                );
                let step = match self.page {
                    Page::Welcome => 0,
                    Page::Options | Page::Installing | Page::Error => 1,
                    Page::Success => 2,
                };
                let mut steps = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(right.min, vec2(right.width(), 26.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                for (i, s) in ["Welcome", "Install", "Ready"].iter().enumerate() {
                    let col = if i == step {
                        ACCENT
                    } else if i < step {
                        TEXT
                    } else {
                        DIM
                    };
                    steps.label(RichText::new(*s).size(12.0).color(col).strong());
                    if i < 2 {
                        steps.label(RichText::new("/ ").color(LINE));
                    }
                }
                let ease =
                    1.0 - (1.0 - (self.since.elapsed().as_secs_f32() / 0.35).min(1.0)).powi(3);
                let clip = Rect::from_min_max(
                    right.min + vec2(0.0, 45.0),
                    right.right_bottom() - vec2(0.0, 60.0),
                );
                let page_rect = clip.translate(vec2(0.0, (1.0 - ease) * 14.0));
                let mut page = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("page", step, self.page as u8))
                        .max_rect(page_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                page.set_clip_rect(clip);
                page.set_opacity(ease);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(clip.height())
                    .show(&mut page, |ui| self.page_ui(ui));
                let mut footer = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_max(
                            pos2(right.left(), right.bottom() - 46.0),
                            right.right_bottom(),
                        ))
                        .layout(Layout::right_to_left(Align::Center)),
                );
                self.footer(&mut footer, ctx);
            });
        ctx.request_repaint_after(Duration::from_millis(
            if ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
                250
            } else {
                33
            },
        ));
    }
}
impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

fn main() -> eframe::Result {
    // Keep unattended installation available for deployment scripts; no UI or music.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/S") || a == "--silent")
    {
        let folder = args
            .iter()
            .position(|s| s.starts_with("/D="))
            .map(|i| args[i..].join(" ")[3..].to_owned())
            .unwrap_or_else(|| default_folder().to_string_lossy().into_owned());
        let desktop = !args.iter().any(|a| a.eq_ignore_ascii_case("/NO_DESKTOP"));
        let (tx, _rx) = mpsc::channel();
        let result = path_from_text(&folder).and_then(|p| install(p, desktop, &tx));
        std::process::exit(if result.is_ok() { 0 } else { 2 });
    }
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    eframe::run_native(
        "EmberStream Setup",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([860.0, 550.0])
                .with_min_inner_size([740.0, 500.0])
                .with_decorations(false)
                .with_resizable(true)
                .with_title("EmberStream Setup")
                .with_icon(icon),
            centered: true,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(Setup::new(cc)))),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_relative_or_unsafe_paths() {
        for input in ["", "relative", "../other", "bad\"path", "C:\\bad\npath"] {
            assert!(path_from_text(input).is_err(), "{input:?}");
        }
    }
    #[test]
    fn checks_installed_bytes_not_just_file_existence() {
        let dir = Scratch::new().unwrap();
        let p = dir.0.join("EmberStream.exe");
        fs::write(&p, b"actual executable").unwrap();
        let hash = sha256_file(&p).unwrap();
        assert_eq!(verified_exe(&dir.0, &hash).unwrap(), p);
        assert!(verified_exe(&dir.0, &"0".repeat(64)).is_err());
    }
    #[test]
    fn renders_all_pages_at_supported_window_sizes() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut app = Setup {
            page: Page::Welcome,
            stage: Stage::Preparing,
            since: Instant::now() - Duration::from_secs(1),
            started: Instant::now(),
            folder: r"C:\Example\EmberStream".into(),
            desktop: true,
            soundtrack: Soundtrack {
                playing: false,
                available: false,
            },
            events: None,
            error: String::new(),
            installed: None,
        };
        for size in [vec2(740.0, 500.0), vec2(860.0, 550.0), vec2(1100.0, 700.0)] {
            for (page, label) in [
                (Page::Welcome, "Studio starts here."),
                (Page::Options, "Make it yours."),
                (Page::Installing, "Setting things up."),
                (Page::Success, "You're ready."),
                (Page::Error, "Setup needs attention."),
            ] {
                app.page = page;
                app.since = Instant::now() - Duration::from_secs(1);
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                        ..Default::default()
                    },
                    |ctx| app.draw(ctx),
                );
                assert!(
                    output.shapes.iter().any(|s| match &s.shape {
                        egui::Shape::Text(t) => t.galley.text() == label,
                        _ => false,
                    }),
                    "missing {label} at {size:?}"
                );
                assert!(!ctx
                    .tessellate(output.shapes, output.pixels_per_point)
                    .is_empty());
            }
        }
    }
    #[test]
    fn stages_are_monotonic() {
        assert!(
            Stage::Preparing.index() < Stage::Installing.index()
                && Stage::Installing.index() < Stage::Verifying.index()
        );
    }
}
