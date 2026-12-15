//! A few line icons painted with egui's painter, so they draw the same with any font.

use craft::egui::{self, Color32, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};

/// The icons the workbench uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Close,
    More,
    Gear,
    ChevronRight,
    ChevronDown,
    Check,
    Cross,
    Dot,
}

/// Paints `icon` into `rect` in `color`.
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new((r * 0.2).clamp(1.2, 2.0), color);
    let at = |x: f32, y: f32| pos2(c.x + x * r, c.y + y * r);
    let line = |a: Pos2, b: Pos2| painter.line_segment([a, b], stroke);
    match icon {
        Icon::Close | Icon::Cross => {
            let k = if icon == Icon::Close { 0.45 } else { 0.55 };
            line(at(-k, -k), at(k, k));
            line(at(-k, k), at(k, -k));
        }
        Icon::More => {
            for x in [-0.6, 0.0, 0.6] {
                painter.circle_filled(at(x, 0.0), r * 0.14, color);
            }
        }
        Icon::Gear => {
            painter.circle_stroke(c, r * 0.38, stroke);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (s, co) = a.sin_cos();
                line(at(co * 0.55, s * 0.55), at(co * 0.85, s * 0.85));
            }
        }
        Icon::ChevronRight => {
            line(at(-0.2, -0.45), at(0.25, 0.0));
            line(at(0.25, 0.0), at(-0.2, 0.45));
        }
        Icon::ChevronDown => {
            line(at(-0.45, -0.2), at(0.0, 0.25));
            line(at(0.0, 0.25), at(0.45, -0.2));
        }
        Icon::Check => {
            line(at(-0.55, 0.0), at(-0.15, 0.45));
            line(at(-0.15, 0.45), at(0.6, -0.45));
        }
        Icon::Dot => {
            painter.circle_filled(c, r * 0.35, color);
        }
    }
}

/// An icon laid out like a small glyph of text.
pub fn icon(ui: &mut Ui, icon: Icon, color: Color32, side: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    paint(ui.painter(), rect, icon, color);
    resp
}

/// A frameless icon button with a hover fill and a tooltip.
pub fn icon_button(ui: &mut Ui, icon: Icon, color: Color32, hover: Color32, tip: &str) -> Response {
    let side = 22.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, hover);
    }
    paint(ui.painter(), rect.shrink(5.0), icon, color);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}
