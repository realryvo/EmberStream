//! A dark "liquid glass" look: translucent floating panels over a soft wallpaper.
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, FontFamily, FontId, Margin, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui};

pub const BLUE: Color32 = Color32::from_rgb(10, 132, 255);
pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
pub const YELLOW: Color32 = Color32::from_rgb(255, 214, 10);
pub const TEXT: Color32 = Color32::from_rgb(242, 242, 247);
pub const DIM: Color32 = Color32::from_rgb(160, 162, 178);

pub fn white(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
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
    v.window_fill = Color32::from_rgb(36, 36, 48);
    v.window_stroke = Stroke::new(1.0_f32, white(30));
    v.window_corner_radius = CornerRadius::same(22);
    v.menu_corner_radius = CornerRadius::same(14);
    v.extreme_bg_color = Color32::from_black_alpha(80);
    v.selection.bg_fill = BLUE;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = Color32::from_rgb(100, 180, 255);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(10);
        w.bg_stroke = Stroke::new(1.0_f32, white(14));
        w.expansion = 0.0;
    }
    v.widgets.inactive.weak_bg_fill = white(18);
    v.widgets.inactive.bg_fill = white(28);
    v.widgets.hovered.weak_bg_fill = white(34);
    v.widgets.hovered.bg_fill = white(44);
    v.widgets.active.weak_bg_fill = white(52);
    v.widgets.active.bg_fill = white(60);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = Margin::same(8);
        s.interaction.selectable_labels = false;
    });
}

/// Base gradient with a few large, soft colour glows.
pub fn wallpaper(ctx: &egui::Context) {
    let r = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    let mut mesh = egui::Mesh::default();
    for (p, c) in [
        (r.left_top(), Color32::from_rgb(28, 30, 58)),
        (r.right_top(), Color32::from_rgb(46, 27, 56)),
        (r.right_bottom(), Color32::from_rgb(18, 40, 56)),
        (r.left_bottom(), Color32::from_rgb(16, 18, 30)),
    ] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
    for (x, y, radius, color) in [
        (0.12, 0.08, 0.42, Color32::from_rgb(70, 90, 255)),
        (0.86, 0.14, 0.36, Color32::from_rgb(255, 70, 150)),
        (0.62, 1.02, 0.46, Color32::from_rgb(0, 170, 210)),
    ] {
        let center = pos2(r.left() + r.width() * x, r.top() + r.height() * y);
        let radius = r.width() * radius;
        let mut glow = egui::Mesh::default();
        glow.colored_vertex(center, color.gamma_multiply(0.30));
        const N: u32 = 48;
        for i in 0..N {
            let a = i as f32 / N as f32 * std::f32::consts::TAU;
            glow.colored_vertex(center + vec2(a.cos(), a.sin()) * radius, Color32::TRANSPARENT);
        }
        for i in 0..N {
            glow.add_triangle(0, 1 + i, 1 + (i + 1) % N);
        }
        painter.add(Shape::mesh(glow));
    }
}

pub fn glass() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(34, 34, 48, 168))
        .stroke(Stroke::new(1.0_f32, white(28)))
        .corner_radius(20)
        .inner_margin(Margin::same(14))
        .shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(70) })
}

/// A lighter card inside a panel.
pub fn card() -> egui::Frame {
    egui::Frame::new().fill(white(10)).stroke(Stroke::new(1.0_f32, white(14))).corner_radius(14).inner_margin(Margin::same(12))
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
    p.rect(rect, 17, fill, Stroke::new(1.0_f32, white(34)), StrokeKind::Inside);
    let galley = p.layout_no_wrap(text.to_owned(), FontId::proportional(14.0), Color32::WHITE);
    let icon_w = if matches!(icon, Icon::None) { 0.0 } else { 18.0 };
    let left = rect.center().x - (galley.size().x + icon_w) / 2.0;
    let c = pos2(left + 5.0, rect.center().y);
    match icon {
        Icon::None => {}
        Icon::Record => {
            p.circle_filled(c, 5.5, RED);
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 2, Color32::WHITE);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(vec![c + vec2(-4.0, -6.0), c + vec2(6.0, 0.0), c + vec2(-4.0, 6.0)], Color32::WHITE, Stroke::NONE));
        }
    }
    p.galley(pos2(left + icon_w, rect.center().y - galley.size().y / 2.0), galley, Color32::WHITE);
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
    ui.painter().rect_filled(rect, 11, white(45).lerp_to_gamma(GREEN, t));
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 9.0, Color32::WHITE);
    response
}

/// A row of choices in one rounded track.
pub fn segmented(ui: &mut Ui, selected: &mut usize, names: &[&str]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().rect_filled(rect, 15, Color32::from_black_alpha(70));
    let w = rect.width() / names.len() as f32;
    for (i, name) in names.iter().enumerate() {
        let part = Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, rect.height())).shrink(3.0);
        let response = ui.interact(part, ui.id().with(("segment", i)), Sense::click());
        if response.clicked() {
            *selected = i;
        }
        let on = *selected == i;
        if on {
            ui.painter().rect_filled(part, 12, white(42));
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
