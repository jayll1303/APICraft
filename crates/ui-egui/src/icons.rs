//! The workbench's icons, drawn from Craft's SVG icon catalog so they match the rest of the suite
//! and follow the theme's icon set.

use craft::behavior::IconId;
use craft::egui::{
    Color32, Painter, Rect, Response, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, Vec2,
    WidgetText, pos2,
};
use craft::ui::primitives::{IconSpec, paint_icon};
use craft::ui::runtime::env::Env;
use craft::ui::style::DataColor;

use crate::theme::{Metrics, corner};

/// The icons the workbench uses.
// The enum is the workbench's whole icon vocabulary; a screen that does not draw some of them
// yet must not turn the shared set into a build error.
#[allow(dead_code)]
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
    FolderOpen,
    NewFolder,
    Plus,
    Play,
    History,
    Environments,
    Sun,
    Moon,
    Search,
    Palette,
    Copy,
    Grip,
}

impl Icon {
    /// The icon's name in Craft's catalog.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Close | Self::Cross => "close",
            Self::More => "more",
            Self::Gear => "settings",
            Self::ChevronRight => "chevron_right",
            Self::ChevronDown => "chevron_down",
            Self::Check => "check",
            Self::Dot => "circle_filled",
            Self::FolderOpen => "folder_open",
            Self::NewFolder => "new_folder",
            Self::Plus => "plus",
            Self::Play => "play",
            Self::History => "clock",
            Self::Environments => "network",
            Self::Sun => "sun",
            Self::Moon => "moon",
            Self::Search => "search",
            Self::Palette => "menu",
            Self::Copy => "copy",
            Self::Grip => "grip",
        }
    }
}

/// Paints `icon` centred in `rect` in `color`, with the theme and direction of `env`.
pub fn paint(painter: &Painter, env: &Env, rect: Rect, icon: Icon, color: Color32) {
    let spec = IconSpec::svg(IconId::new(icon.name())).data_color(DataColor::new(color));
    paint_icon(painter, &env.tokens, env.direction, rect, &spec);
}

/// An icon laid out like a small glyph of text.
pub fn icon(ui: &mut Ui, icon: Icon, color: Color32, side: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    paint(ui.painter(), &Env::of(ui), rect, icon, color);
    resp
}

/// A frameless icon button with a hover fill and a tooltip.
pub fn icon_button(ui: &mut Ui, icon: Icon, color: Color32, hover: Color32, tip: &str) -> Response {
    let m = Metrics::of(ui);
    sized_button(ui, icon, color, hover, tip, m.control_sm_h, m.icon_sm)
}

/// A title-bar action: the same button at the regular control and icon size, so the window's
/// main actions read at a glance.
pub fn bar_button(ui: &mut Ui, icon: Icon, color: Color32, hover: Color32, tip: &str) -> Response {
    let m = Metrics::of(ui);
    sized_button(ui, icon, color, hover, tip, m.control_h, m.icon_md)
}

/// A text button for a bar: as tall as [`bar_button`], with its text centred on the same line as
/// the icons beside it. Text wider than `max_width` ends in an ellipsis. `outline` draws a thin
/// border in that colour, for a button that must stand out.
pub fn bar_text_button(
    ui: &mut Ui,
    text: impl Into<WidgetText>,
    hover: Color32,
    outline: Option<Color32>,
    max_width: f32,
    tip: &str,
) -> Response {
    let m = Metrics::of(ui);
    let pad = m.pad_chip;
    let galley = text.into().into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        (max_width - pad * 2.0).max(0.0),
        TextStyle::Button,
    );
    let size = Vec2::new(galley.size().x + pad * 2.0, m.control_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let inner = rect.shrink2(Vec2::new(
        0.0,
        (m.control_h - m.control_sm_h).max(0.0) / 2.0,
    ));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(inner, corner(m.radius_sm), hover);
    }
    if let Some(color) = outline {
        ui.painter().rect_stroke(
            inner,
            corner(m.radius_sm),
            Stroke::new(1.0, color),
            StrokeKind::Inside,
        );
    }
    let text_pos = pos2(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
    let label = galley.text().to_owned();
    ui.painter()
        .galley(text_pos, galley, ui.visuals().text_color());
    resp.widget_info(|| {
        craft::egui::WidgetInfo::labeled(craft::egui::Role::Button, ui.is_enabled(), &label)
    });
    let resp = resp.on_hover_cursor(craft::egui::CursorIcon::PointingHand);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

fn sized_button(
    ui: &mut Ui,
    icon: Icon,
    color: Color32,
    hover: Color32,
    tip: &str,
    side: f32,
    glyph_side: f32,
) -> Response {
    let m = Metrics::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, corner(m.radius_sm), hover);
    }
    let glyph = Rect::from_center_size(rect.center(), Vec2::splat(glyph_side));
    paint(ui.painter(), &Env::of(ui), glyph, icon, color);
    resp.widget_info(|| {
        craft::egui::WidgetInfo::labeled(craft::egui::Role::Button, ui.is_enabled(), tip)
    });
    let resp = resp.on_hover_cursor(craft::egui::CursorIcon::PointingHand);
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::ui::primitives::has_icon;

    #[test]
    fn every_icon_is_in_the_craft_catalog() {
        let all = [
            Icon::Close,
            Icon::More,
            Icon::Gear,
            Icon::ChevronRight,
            Icon::ChevronDown,
            Icon::Check,
            Icon::Cross,
            Icon::Dot,
            Icon::FolderOpen,
            Icon::NewFolder,
            Icon::Plus,
            Icon::Play,
            Icon::History,
            Icon::Environments,
            Icon::Sun,
            Icon::Moon,
            Icon::Search,
            Icon::Palette,
            Icon::Copy,
            Icon::Grip,
        ];
        for icon in all {
            assert!(
                has_icon(&IconId::new(icon.name())),
                "{icon:?} names `{}`, which the catalog lacks",
                icon.name()
            );
        }
    }
}
