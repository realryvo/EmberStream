//! Layout is measured in egui points so DPI, window width and scrollbar changes
//! cannot push a thumbnail's metadata into another card.
use super::{duration_text, size_text, Item};
use crate::theme::{self, ACCENT, DIM, GREEN, YELLOW};
use eframe::egui::{self, pos2, vec2, Align, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use std::ops::Range;

const GAP: f32 = 14.0;
const INSET: f32 = 10.0;
const FOOTER: f32 = 98.0;
const MIN_CARD: f32 = 284.0;

struct Layout {
    columns: usize,
    width: f32,
    height: f32,
}

impl Layout {
    fn new(available: f32) -> Self {
        let columns = ((available + GAP) / (MIN_CARD + GAP)).floor().clamp(1., 4.) as usize;
        let width = ((available - GAP * (columns - 1) as f32) / columns as f32).floor().max(1.);
        let height = ((width - 2. * INSET).max(0.) * 9. / 16.).round() + FOOTER + 2. * INSET;
        Self { columns, width, height }
    }

    fn bounds(&self, origin: egui::Pos2, index: usize) -> Rect {
        let x = (index % self.columns) as f32 * (self.width + GAP);
        let y = (index / self.columns) as f32 * (self.height + GAP);
        Rect::from_min_size(origin + vec2(x, y), vec2(self.width, self.height))
    }

    fn visible(&self, viewport: Rect, count: usize) -> Range<usize> {
        let pitch = self.height + GAP;
        let first = (viewport.top() / pitch).floor() as usize;
        let last = (viewport.bottom() / pitch).ceil() as usize;
        (first * self.columns).min(count)..(last * self.columns).min(count)
    }
}

/// Draw just the rows in view. Return their indices to prioritize thumbnail work.
pub fn show(ui: &mut Ui, count: usize, reset: bool, mut draw: impl FnMut(&mut Ui, Rect, usize)) -> Range<usize> {
    let mut scroll = egui::ScrollArea::vertical().id_salt("capture-grid").auto_shrink([false, false]);
    if reset { scroll = scroll.vertical_scroll_offset(0.); }
    scroll.show_viewport(ui, |ui, viewport| {
        let origin = ui.max_rect().min;
        let layout = Layout::new(ui.available_width() - 10.); // leave room for the floating scrollbar
        let rows = count.div_ceil(layout.columns);
        ui.set_min_height((rows as f32 * (layout.height + GAP) - GAP).max(0.));
        let visible = layout.visible(viewport, count);
        for index in visible.clone() {
            draw(ui, layout.bounds(origin, index), index);
        }
        visible
    }).inner
}

pub struct Card<'a> {
    pub item: &'a Item,
    pub selected: bool,
    pub texture: Option<egui::TextureId>,
    pub duration: Option<f64>,
    pub shared: bool,
    pub can_edit: bool,
    pub can_encode: bool,
    pub idle: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action { Play, Edit, Highlight(u32), Share, Copy, Revoke }

impl Card<'_> {
    pub fn show(&self, parent: &mut Ui, rect: Rect) -> Option<Action> {
        let mut action = None;
        let border = if self.selected { ACCENT } else { theme::LINE };
        parent.painter().rect(rect, 10, theme::PANEL, Stroke::new(1.0_f32, border), StrokeKind::Inside);
        let inner = rect.shrink(INSET);
        // Always create a *vertical* child with its own width and clip bounds.
        let mut ui = parent.new_child(egui::UiBuilder::new().id_salt(&self.item.path)
            .max_rect(inner).layout(egui::Layout::top_down(Align::Min)));
        ui.set_clip_rect(rect.intersect(parent.clip_rect()));
        ui.spacing_mut().item_spacing = vec2(6., 5.);
        ui.spacing_mut().button_padding = vec2(8., 4.);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        let (preview, response) = ui.allocate_exact_size(vec2(inner.width(), inner.height() - FOOTER), Sense::click());
        let painter = ui.painter();
        painter.rect_filled(preview, 6, theme::RAISED);
        if let Some(texture) = self.texture {
            painter.image(texture, preview, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);
        }
        let center = preview.center();
        painter.circle_filled(center, 20., if response.hovered() { ACCENT } else { Color32::from_black_alpha(165) });
        painter.add(egui::Shape::convex_polygon(vec![center + vec2(-5., -9.), center + vec2(10., 0.),
            center + vec2(-5., 9.)], Color32::WHITE, Stroke::NONE));
        if let Some(seconds) = self.duration {
            let galley = painter.layout_no_wrap(duration_text(seconds), FontId::proportional(12.), Color32::WHITE);
            let end = preview.right_bottom() - vec2(6., 6.);
            let badge = Rect::from_min_max(end - galley.size() - vec2(12., 6.), end);
            painter.rect_filled(badge, 4, Color32::from_black_alpha(210));
            painter.galley(badge.min + vec2(6., 3.), galley, Color32::WHITE);
        }
        if response.on_hover_text("Play in your video player").clicked() { action = Some(Action::Play); }
        ui.add_space(2.);
        ui.add(egui::Label::new(RichText::new(self.item.name()).strong().size(15.)).truncate())
            .on_hover_text(self.item.path.display().to_string());
        let (kind, color) = if self.item.recovered { ("Recovered", YELLOW) }
            else if self.item.gaming { ("Gaming", ACCENT) } else { ("Studio", DIM) };
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 16.;
            ui.label(RichText::new(kind).color(color).size(12.).strong());
            ui.label(RichText::new(format!("·  {}", size_text(self.item.bytes))).size(12.).color(DIM));
            if self.shared { ui.label(RichText::new("·  Shared").size(12.).color(GREEN)); }
        });
        let controls = inner.with_min_y(inner.bottom() - 30.);
        let mut buttons = ui.new_child(egui::UiBuilder::new().id_salt("actions")
            .max_rect(controls).layout(egui::Layout::left_to_right(Align::Center)));
        if controls.width() < 224. {
            buttons.menu_button("Actions", |ui| self.actions(ui, &mut action));
        } else {
            self.actions(&mut buttons, &mut action);
        }
        action
    }

    fn actions(&self, ui: &mut Ui, action: &mut Option<Action>) {
        if ui.add_enabled(self.can_edit, egui::Button::new("Edit")).clicked() {
            *action = Some(Action::Edit);
        }
        ui.add_enabled_ui(self.can_encode, |ui| {
            ui.menu_button("Highlight", |ui| {
                for seconds in [30, 60, 120] {
                    if ui.button(format!("Last {seconds} seconds")).clicked() {
                        *action = Some(Action::Highlight(seconds));
                        ui.close_menu();
                    }
                }
            });
        });
        if self.shared {
            if ui.available_width() < 154. && ui.layout().is_horizontal() {
                ui.menu_button("Shared", |ui| self.link_actions(ui, action));
            } else {
                self.link_actions(ui, action);
            }
        } else if ui.add_enabled(self.can_encode, egui::Button::new(RichText::new("Share").color(ACCENT))).clicked() {
            *action = Some(Action::Share);
        }
    }

    fn link_actions(&self, ui: &mut Ui, action: &mut Option<Action>) {
        if ui.button("Copy link").clicked() { *action = Some(Action::Copy); }
        if ui.add_enabled(self.idle, egui::Button::new("Revoke")).clicked() { *action = Some(Action::Revoke); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stay_in_rows_and_fit_at_each_column_breakpoint() {
        for width in [224., 284., 540., 581., 582., 740., 880., 1180., 1600.] {
            let layout = Layout::new(width);
            let origin = pos2(12., 50.);
            for i in 0..103 {
                let current = layout.bounds(origin, i);
                assert!(current.right() <= origin.x + width);
                if i % layout.columns != 0 {
                    let left = layout.bounds(origin, i - 1);
                    assert_eq!(current.top(), left.top());
                    assert!(left.right() + GAP <= current.left());
                }
                if i >= layout.columns {
                    let above = layout.bounds(origin, i - layout.columns);
                    assert_eq!(above.left(), current.left());
                    assert_eq!(above.bottom() + GAP, current.top());
                }
            }
        }
    }

    #[test]
    fn large_library_renders_only_visible_rows_including_partial_last_row() {
        let layout = Layout::new(1180.);
        let count = 10_003;
        let end = layout.bounds(egui::Pos2::ZERO, count - 1).bottom();
        let last = layout.visible(Rect::from_min_max(pos2(0., end - 640.), pos2(1180., end)), count);
        assert_eq!(last.end, count);
        assert!(last.len() <= 4 * layout.columns);
        let first = layout.visible(Rect::from_min_size(egui::Pos2::ZERO, vec2(1180., 640.)), count);
        assert_eq!(first.start, 0);
        assert!(first.len() <= 4 * layout.columns);
    }

    #[test]
    fn rendered_labels_and_actions_are_single_line_and_below_preview() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for width in [250., 284., 300., 340., 421., 540.] {
            let rect = Rect::from_min_size(pos2(20., 20.), vec2(width, Layout::new(width).height));
            let bottom = rect.bottom() - INSET - FOOTER;
            for shared in [false, true] {
                let output = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let item = Item {
                            path: format!("{}.mkv", "long-video-name-".repeat(30)).into(),
                            bytes: 11 * 1024 * 1024,
                            modified: std::time::UNIX_EPOCH,
                            gaming: true,
                            recovered: false,
                        };
                        let card = Card { item: &item, selected: false, texture: None, duration: Some(80.),
                            shared, can_edit: true, can_encode: true, idle: true };
                        // The screenshot regression occurred inside a horizontal row.
                        ui.horizontal_top(|ui| { card.show(ui, rect); });
                    });
                });
                let mut actions = Vec::new();
                for shape in output.shapes {
                    if let egui::Shape::Text(t) = shape.shape {
                        let text = t.galley.text();
                        if text == "1:20" { continue; }
                        assert_eq!(t.galley.rows.len(), 1, "wrapped {text} at {width}");
                        let r = Rect::from_min_size(t.pos, t.galley.size());
                        assert!(rect.contains_rect(r) && r.top() >= bottom, "{text} at {r:?}, card {rect:?}");
                        if matches!(text, "Edit" | "Highlight" | "Share" | "Shared" | "Copy link" | "Revoke") {
                            assert!(r.top() >= rect.bottom() - INSET - 30.);
                            actions.push(r);
                        }
                    }
                }
                assert!(actions.len() >= 3, "missing controls at width {width}");
                assert!(actions.windows(2).all(|a| a[0].right() < a[1].left()));
            }
        }
    }
}
