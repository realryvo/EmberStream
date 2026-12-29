//! The "Pro Studio" look: flat charcoal panels with an ember accent.
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, FontFamily, FontId, Margin, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui};

pub const ACCENT: Color32 = Color32::from_rgb(255, 106, 61);
/// Text on top of the accent colour.
pub const ON_ACCENT: Color32 = Color32::from_rgb(25, 10, 4);
pub const BG: Color32 = Color32::from_rgb(14, 15, 17);
pub const BAR: Color32 = Color32::from_rgb(20, 21, 24);
pub const PANEL: Color32 = Color32::from_rgb(23, 24, 27);
pub const LINE: Color32 = Color32::from_rgb(38, 40, 45);
pub const RAISED: Color32 = Color32::from_rgb(38, 40, 45);
pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
pub const YELLOW: Color32 = Color32::from_rgb(255, 214, 10);
pub const TEXT: Color32 = Color32::from_rgb(232, 232, 234);
pub const DIM: Color32 = Color32::from_rgb(139, 143, 152);

pub fn white(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

pub fn install(ctx: &egui::Context) {
    // Use the system's own UI font when it is there.
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    if let Some(bytes) = ["SegUIVar.ttf", "segoeui.ttf"].iter().find_map(|f| std::fs::read(format!("{root}\\Fonts\\{f}")).ok()) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("system".into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
        ctx.set_fonts(fonts);
    }
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0_f32, LINE);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = Color32::from_black_alpha(80);
    v.selection.bg_fill = Color32::from_rgb(130, 56, 34);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(6);
        w.bg_stroke = Stroke::new(1.0_f32, white(14));
        w.expansion = 0.0;
    }
    v.widgets.inactive.weak_bg_fill = RAISED;
    v.widgets.inactive.bg_fill = Color32::from_rgb(52, 54, 61);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(50, 52, 59);
    v.widgets.hovered.bg_fill = Color32::from_rgb(64, 67, 75);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(62, 65, 73);
    v.widgets.active.bg_fill = Color32::from_rgb(74, 77, 86);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = Margin::same(8);
        s.interaction.selectable_labels = false;
    });
}

/// The flat window background.
pub fn wallpaper(ctx: &egui::Context) {
    ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.screen_rect(), 0, BG);
}

/// A floating box: pop-up windows.
pub fn glass() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(10)
        .inner_margin(Margin::same(14))
        .shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(130) })
}

/// A lighter card inside a panel.
pub fn card() -> egui::Frame {
    egui::Frame::new().fill(Color32::from_rgb(29, 30, 34)).stroke(Stroke::new(1.0_f32, LINE)).corner_radius(8).inner_margin(Margin::same(10))
}

pub fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).strong().color(DIM));
}

pub fn caption(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).size(11.5).color(color)).wrap());
}

#[derive(Clone, Copy)]
pub enum Icon {
    None,
    Record,
    Stop,
    Play,
}

pub fn capsule(ui: &mut Ui, icon: Icon, text: &str, fill: Color32, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let fill = if response.hovered() { fill.lerp_to_gamma(Color32::WHITE, 0.10) } else { fill };
    let p = ui.painter();
    p.rect(rect, 6, fill, Stroke::new(1.0_f32, white(14)), StrokeKind::Inside);
    let ink = if fill.r() > 230 && fill.g() > 80 && fill.b() < 110 { ON_ACCENT } else { Color32::WHITE };
    let galley = p.layout_no_wrap(text.to_owned(), FontId::proportional(14.0), ink);
    let icon_w = if matches!(icon, Icon::None) { 0.0 } else { 18.0 };
    let left = rect.center().x - (galley.size().x + icon_w) / 2.0;
    let c = pos2(left + 5.0, rect.center().y);
    match icon {
        Icon::None => {}
        Icon::Record => {
            p.circle_filled(c, 5.5, RED);
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 2, ink);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(vec![c + vec2(-4.0, -6.0), c + vec2(6.0, 0.0), c + vec2(-4.0, 6.0)], ink, Stroke::NONE));
        }
    }
    p.galley(pos2(left + icon_w, rect.center().y - galley.size().y / 2.0), galley, ink);
    response
}

/// An on/off switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool(response.id, *on);
    ui.painter().rect_filled(rect, 11, white(45).lerp_to_gamma(ACCENT, t));
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 9.0, Color32::WHITE);
    response
}

/// A row of choices in one rounded track.
pub fn segmented(ui: &mut Ui, selected: &mut usize, names: &[&str]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().rect_filled(rect, 6, Color32::from_black_alpha(70));
    let w = rect.width() / names.len() as f32;
    for (i, name) in names.iter().enumerate() {
        let part = Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, rect.height())).shrink(3.0);
        let response = ui.interact(part, ui.id().with(("segment", i)), Sense::click());
        if response.clicked() {
            *selected = i;
        }
        let on = *selected == i;
        if on {
            ui.painter().rect_filled(part, 5, white(42));
        }
        let color = if on || response.hovered() { TEXT } else { DIM };
        ui.painter().text(part.center(), egui::Align2::CENTER_CENTER, *name, FontId::proportional(12.5), color);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Light {
    Close,
    Minimize,
    Zoom,
}

/// The three window buttons.
pub fn traffic_lights(ui: &mut Ui) -> Option<Light> {
    let (rect, group) = ui.allocate_exact_size(vec2(62.0, 22.0), Sense::hover());
    let hovered = group.hovered() || ui.rect_contains_pointer(rect);
    let mut clicked = None;
    for (i, (light, color)) in [
        (Light::Close, Color32::from_rgb(255, 95, 87)),
        (Light::Minimize, Color32::from_rgb(254, 188, 46)),
        (Light::Zoom, Color32::from_rgb(40, 200, 64)),
    ]
    .into_iter()
    .enumerate()
    {
        let c = pos2(rect.left() + 8.0 + i as f32 * 22.0, rect.center().y);
        let response = ui.interact(Rect::from_center_size(c, vec2(18.0, 18.0)), ui.id().with(("light", i)), Sense::click());
        ui.painter().circle_filled(c, 6.5, color);
        if hovered {
            let s = Stroke::new(1.4_f32, Color32::from_black_alpha(150));
            let p = ui.painter();
            match light {
                Light::Close => {
                    p.line_segment([c + vec2(-2.5, -2.5), c + vec2(2.5, 2.5)], s);
                    p.line_segment([c + vec2(-2.5, 2.5), c + vec2(2.5, -2.5)], s);
                }
                Light::Minimize => {
                    p.line_segment([c + vec2(-3.0, 0.0), c + vec2(3.0, 0.0)], s);
                }
                Light::Zoom => {
                    p.line_segment([c + vec2(-3.0, 0.0), c + vec2(3.0, 0.0)], s);
                    p.line_segment([c + vec2(0.0, -3.0), c + vec2(0.0, 3.0)], s);
                }
            }
        }
        if response.clicked() {
            clicked = Some(light);
        }
    }
    clicked
}
