//! A free-form workspace: panels you can drag, resize, hide and bring back.
use crate::theme::{ACCENT, DIM, LINE, PANEL, TEXT};
use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use serde::{Deserialize, Serialize};

/// A panel's place, as fractions of the workspace so it follows the window size.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Slot {
    pub id: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub open: bool,
}

pub struct Spec {
    pub id: &'static str,
    pub title: &'static str,
    /// Default x, y, w, h.
    pub at: [f32; 4],
    pub open: bool,
}

const MIN: egui::Vec2 = vec2(180.0, 110.0);
const HEADER: f32 = 32.0;
const SNAP: f32 = 12.0;

#[derive(Clone)]
struct Grab {
    id: String,
    /// Which edges follow the pointer. All four false means the whole panel moves.
    edges: [bool; 4],
    origin: Pos2,
    start: Rect,
}

fn fresh(s: &Spec) -> Slot {
    let [x, y, w, h] = s.at;
    Slot { id: s.id.into(), x, y, w, h, open: s.open }
}

/// Add panels that are new, drop ones that no longer exist. Order is back to front.
pub fn sync(layout: &mut Vec<Slot>, specs: &[Spec]) {
    layout.retain(|p| specs.iter().any(|s| s.id == p.id) && [p.x, p.y, p.w, p.h].iter().all(|v| v.is_finite()));
    for s in specs {
        if !layout.iter().any(|p| p.id == s.id) {
            layout.push(fresh(s));
        }
    }
}

pub fn reset(layout: &mut Vec<Slot>, specs: &[Spec]) {
    *layout = specs.iter().map(fresh).collect();
}

/// Open a panel and put it on top.
pub fn reveal(layout: &mut Vec<Slot>, id: &str) {
    if let Some(i) = layout.iter().position(|p| p.id == id) {
        let mut p = layout.remove(i);
        p.open = true;
        layout.push(p);
    }
}

/// The "Layout" drop-down: show or hide panels, lock them, or start over.
pub fn menu(ui: &mut Ui, layout: &mut Vec<Slot>, specs: &[Spec], locked: &mut bool) {
    sync(layout, specs);
    ui.menu_button("Layout", |ui| {
        ui.set_min_width(170.0);
        for s in specs {
            if let Some(p) = layout.iter_mut().find(|p| p.id == s.id) {
                if ui.checkbox(&mut p.open, s.title).changed() && p.open {
                    reveal(layout, s.id);
                }
            }
        }
        ui.separator();
        ui.checkbox(locked, "Lock panels");
        if ui.button("Reset layout").clicked() {
            reset(layout, specs);
            ui.close_menu();
        }
    });
}

fn to_screen(p: &Slot, area: Rect) -> Rect {
    // Never bigger than the workspace or smaller than usable.
    let size = vec2(p.w * area.width(), p.h * area.height()).max(MIN).min(area.size());
    let min = (area.min + vec2(p.x * area.width(), p.y * area.height())).min(area.max - size).max(area.min);
    Rect::from_min_size(min, size)
}

fn nearest(value: f32, lines: &[f32]) -> Option<f32> {
    lines.iter().map(|l| l - value).filter(|d| d.abs() < SNAP).min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

/// Where a dragged panel ends up: snapped to its neighbours and kept inside the workspace.
fn dragged(start: Rect, edges: [bool; 4], delta: egui::Vec2, area: Rect, others: &[Rect]) -> Rect {
    let xs: Vec<f32> = others.iter().flat_map(|r| [r.left(), r.right()]).chain([area.left(), area.right()]).collect();
    let ys: Vec<f32> = others.iter().flat_map(|r| [r.top(), r.bottom()]).chain([area.top(), area.bottom()]).collect();
    let mut r = start;
    let [left, right, top, bottom] = edges;
    if edges == [false; 4] {
        r = r.translate(delta);
        let dx = nearest(r.left(), &xs).or_else(|| nearest(r.right(), &xs)).unwrap_or(0.0);
        let dy = nearest(r.top(), &ys).or_else(|| nearest(r.bottom(), &ys)).unwrap_or(0.0);
        r = r.translate(vec2(dx, dy));
        let min = r.min.min(area.max - r.size()).max(area.min);
        return Rect::from_min_size(min, r.size());
    }
    let snap = |v: f32, lines: &[f32]| v + nearest(v, lines).unwrap_or(0.0);
    if left {
        r.min.x = snap(r.min.x + delta.x, &xs).max(area.left()).min(r.max.x - MIN.x);
    }
    if right {
        r.max.x = snap(r.max.x + delta.x, &xs).min(area.right()).max(r.min.x + MIN.x);
    }
    if top {
        r.min.y = snap(r.min.y + delta.y, &ys).max(area.top()).min(r.max.y - MIN.y);
    }
    if bottom {
        r.max.y = snap(r.max.y + delta.y, &ys).min(area.bottom()).max(r.min.y + MIN.y);
    }
    r
}

/// Draw every open panel in `area`; `content` fills in each body.
pub fn show(ui: &mut Ui, area: Rect, layout: &mut Vec<Slot>, specs: &[Spec], locked: bool, mut content: impl FnMut(&mut Ui, &'static str)) {
    sync(layout, specs);
    let ctx = ui.ctx().clone();
    let key = Id::new("panel-grab");
    let mut grab: Option<Grab> = ctx.data(|d| d.get_temp::<Option<Grab>>(key)).flatten();
    let pointer = ctx.input(|i| i.pointer.interact_pos());

    // A press anywhere on a panel brings it to the front (but not through pop-ups).
    let mut raise = None;
    if ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(p) = pointer.filter(|p| ctx.layer_id_at(*p) == Some(ui.layer_id())) {
            raise = layout.iter().rev().find(|s| s.open && to_screen(s, area).contains(p)).map(|s| s.id.clone());
        }
    }

    let mut closed = None;
    for i in 0..layout.len() {
        let slot = layout[i].clone();
        let Some(spec) = specs.iter().find(|s| s.id == slot.id).filter(|_| slot.open) else { continue };
        let full = to_screen(&slot, area);
        let r = full.shrink(4.0);
        let id = Id::new(("panel", spec.id));
        // Swallows clicks so panels underneath do not react.
        ui.interact(r, id.with("back"), Sense::click_and_drag());
        ui.painter().rect(r, 8, PANEL, Stroke::new(1.0_f32, LINE), StrokeKind::Inside);

        let head = Rect::from_min_size(r.min, vec2(r.width(), HEADER));
        ui.painter().line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0_f32, LINE));
        ui.painter().text(head.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, spec.title.to_uppercase(), egui::FontId::proportional(11.5), TEXT);
        if !locked {
            let bar = ui.interact(head, id.with("head"), Sense::click_and_drag());
            if bar.hovered() || bar.dragged() {
                ctx.set_cursor_icon(if bar.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            }
            if bar.drag_started() {
                if let Some(origin) = ctx.input(|i| i.pointer.press_origin()) {
                    grab = Some(Grab { id: slot.id.clone(), edges: [false; 4], origin, start: full });
                }
            }
            let x = Rect::from_center_size(head.right_center() - vec2(16.0, 0.0), vec2(20.0, 20.0));
            let close = ui.interact(x, id.with("close"), Sense::click()).on_hover_text("Hide (bring back from Layout)");
            let color = if close.hovered() { TEXT } else { DIM };
            for (a, b) in [(vec2(-3.5, -3.5), vec2(3.5, 3.5)), (vec2(-3.5, 3.5), vec2(3.5, -3.5))] {
                ui.painter().line_segment([x.center() + a, x.center() + b], Stroke::new(1.3_f32, color));
            }
            if close.clicked() {
                closed = Some(slot.id.clone());
            }
        }

        let body = Rect::from_min_max(pos2(r.left(), head.bottom()), r.max).shrink(8.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(id));
        child.set_clip_rect(body.expand(4.0).intersect(ui.clip_rect()));
        content(&mut child, spec.id);

        if locked {
            continue;
        }
        // Resize from any edge or corner. Added last so they win over the content.
        let (w, c) = (6.0, 14.0);
        let strip = |a: Pos2, b: Pos2| Rect::from_two_pos(a, b);
        let handles = [
            (strip(r.left_top() + vec2(-3.0, c), r.left_bottom() + vec2(w - 3.0, -c)), [true, false, false, false], CursorIcon::ResizeHorizontal),
            (strip(r.right_top() + vec2(3.0, c), r.right_bottom() + vec2(3.0 - w, -c)), [false, true, false, false], CursorIcon::ResizeHorizontal),
            (strip(r.left_top() + vec2(c, -3.0), r.right_top() + vec2(-c - 28.0, w - 3.0)), [false, false, true, false], CursorIcon::ResizeVertical),
            (strip(r.left_bottom() + vec2(c, 3.0), r.right_bottom() + vec2(-c, 3.0 - w)), [false, false, false, true], CursorIcon::ResizeVertical),
            (Rect::from_min_size(r.min - vec2(3.0, 3.0), vec2(c, c)), [true, false, true, false], CursorIcon::ResizeNwSe),
            (Rect::from_min_size(pos2(r.right() - 7.0, r.top() - 4.0), vec2(10.0, 10.0)), [false, true, true, false], CursorIcon::ResizeNeSw),
            (Rect::from_min_size(pos2(r.left() - 3.0, r.bottom() - c + 3.0), vec2(c, c)), [true, false, false, true], CursorIcon::ResizeNeSw),
            (Rect::from_min_size(r.max - vec2(c - 3.0, c - 3.0), vec2(c, c)), [false, true, false, true], CursorIcon::ResizeNwSe),
        ];
        for (n, (rect, edges, cursor)) in handles.into_iter().enumerate() {
            let h = ui.interact(rect, id.with(("edge", n)), Sense::drag());
            if h.hovered() || h.dragged() {
                ctx.set_cursor_icon(cursor);
            }
            if h.drag_started() {
                if let Some(origin) = ctx.input(|i| i.pointer.press_origin()) {
                    grab = Some(Grab { id: slot.id.clone(), edges, origin, start: full });
                }
            }
        }
        // The corner grip.
        for k in [5.0, 9.0] {
            ui.painter().line_segment([r.max - vec2(k, 2.0), r.max - vec2(2.0, k)], Stroke::new(1.0_f32, Color32::from_white_alpha(50)));
        }
    }

    if !ctx.input(|i| i.pointer.primary_down()) {
        grab = None;
    }
    if let (Some(g), Some(p)) = (&grab, pointer) {
        let others: Vec<Rect> = layout.iter().filter(|s| s.open && s.id != g.id).map(|s| to_screen(s, area)).collect();
        let r = dragged(g.start, g.edges, p - g.origin, area, &others);
        if let Some(s) = layout.iter_mut().find(|s| s.id == g.id) {
            s.x = (r.left() - area.left()) / area.width();
            s.y = (r.top() - area.top()) / area.height();
            s.w = r.width() / area.width();
            s.h = r.height() / area.height();
            ui.painter().rect_stroke(r.shrink(4.0), 8, Stroke::new(1.5_f32, ACCENT), StrokeKind::Outside);
        }
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(key, grab));

    if let Some(id) = closed {
        if let Some(s) = layout.iter_mut().find(|s| s.id == id) {
            s.open = false;
        }
    }
    if let Some(id) = raise {
        if layout.last().is_some_and(|l| l.id != id) {
            reveal(layout, &id);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    #[test]
    fn moving_snaps_and_stays_inside() {
        let area = rect(0.0, 0.0, 1000.0, 800.0);
        let r = dragged(rect(100.0, 100.0, 200.0, 200.0), [false; 4], vec2(194.0, -95.0), area, &[rect(500.0, 0.0, 200.0, 200.0)]);
        assert_eq!(r, rect(300.0, 0.0, 200.0, 200.0));
        let r = dragged(rect(100.0, 100.0, 200.0, 200.0), [false; 4], vec2(5000.0, 5000.0), area, &[]);
        assert_eq!(r, rect(800.0, 600.0, 200.0, 200.0));
    }

    #[test]
    fn resizing_keeps_a_minimum() {
        let area = rect(0.0, 0.0, 1000.0, 800.0);
        let r = dragged(rect(100.0, 100.0, 400.0, 300.0), [false, true, false, true], vec2(-900.0, -900.0), area, &[]);
        assert_eq!(r.size(), MIN);
    }

    #[test]
    fn saved_layouts_gain_new_panels_and_lose_old_ones() {
        let specs = [Spec { id: "a", title: "A", at: [0.0, 0.0, 0.5, 0.5], open: true }, Spec { id: "b", title: "B", at: [0.5, 0.0, 0.5, 0.5], open: false }];
        let mut layout = vec![Slot { id: "gone".into(), x: 0.0, y: 0.0, w: 1.0, h: 1.0, open: true }];
        sync(&mut layout, &specs);
        assert_eq!(layout.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        reveal(&mut layout, "b");
        assert!(layout[1].open && layout[1].id == "b");
    }
}
