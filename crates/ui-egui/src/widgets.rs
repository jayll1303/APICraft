//! The component kit the workbench is built from: buttons, pills, chips, badges, section tabs,
//! a search field and empty states, plus key-value tables and code editors with JSON colouring.
//! Every part takes its colours from [`Palette`] and its spacing from [`crate::theme::Metrics`].

use std::sync::Arc;

use apicraft_core::KeyValue;
use craft::egui::{
    self, Color32, FontId, Galley, Rect, Response, RichText, Sense, TextBuffer, TextFormat, Ui,
    Vec2, pos2, text::LayoutJob, vec2,
};
use craft::ui::runtime::env::Env;

use crate::icons::{Icon, icon, icon_button, paint};
use crate::theme::{Metrics, Palette, corner, margin};

/// Underlined section tabs. Each item is its value, its label, a count drawn as a badge (hidden
/// at zero) and whether the section holds anything, drawn as a dot when there is no count.
/// Returns whether the selection changed.
pub fn section_tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    items: &[(T, &str, Option<usize>, bool)],
) -> bool {
    let m = p.m;
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    let dot = (m.icon_sm * 0.375).round();
    let mut changed = false;
    // Wrapped, so every section stays reachable when the editor column is narrow.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_tight;
        for &(value, label, count, has_content) in items {
            let on = *current == value;
            let text =
                ui.painter()
                    .layout_no_wrap(label.to_string(), body.clone(), Color32::PLACEHOLDER);
            let count = count.filter(|n| *n > 0).map(|n| {
                ui.painter()
                    .layout_no_wrap(n.to_string(), small.clone(), Color32::PLACEHOLDER)
            });
            let badge_w = count
                .as_ref()
                .map(|g| (g.size().x + m.pad_chip * 2.0).max(g.size().y));
            let extra = match (badge_w, has_content) {
                (Some(w), _) => m.gap_inline + w,
                (None, true) => m.gap_inline + dot,
                (None, false) => 0.0,
            };
            let size = egui::vec2(text.size().x + m.pad_control * 2.0 + extra, m.control_h);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(
                    rect,
                    corner(m.radius_control),
                    if on { p.selected } else { p.hover },
                );
            }
            let fg = if on {
                p.accent_text
            } else if resp.hovered() {
                p.text
            } else {
                p.muted
            };
            let painter = ui.painter();
            let cy = rect.center().y;
            let mut x = rect.left() + m.pad_control;
            let text_w = text.size().x;
            painter.galley(pos2(x, cy - text.size().y / 2.0), text, fg);
            x += text_w + m.gap_inline;
            if let (Some(g), Some(w)) = (count, badge_w) {
                let r = Rect::from_min_size(pos2(x, cy - g.size().y / 2.0), vec2(w, g.size().y));
                let (bg, bfg) = if on {
                    (p.accent, p.on_accent)
                } else {
                    (p.chrome, p.muted)
                };
                painter.rect_filled(r, corner(r.height() / 2.0), bg);
                painter.galley(r.center() - g.size() / 2.0, g, bfg);
            } else if has_content {
                let c = if on { p.accent } else { p.muted };
                painter.circle_filled(pos2(x + dot / 2.0, cy), dot / 2.0, c);
            }
            if on {
                let y = rect.bottom() - 1.0;
                painter.line_segment(
                    [pos2(rect.left(), y), pos2(rect.right(), y)],
                    egui::Stroke::new(2.0, p.accent),
                );
            }
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, label));
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() && !on {
                *current = value;
                changed = true;
            }
        }
    });
    changed
}

/// An HTTP verb on a rounded fill tinted with the verb's colour. A `compact` pill is as wide as
/// its verb; otherwise every pill is as wide as the widest short verb, so names after it line up.
pub fn method_pill(ui: &mut Ui, p: &Palette, method: &str, compact: bool) -> Response {
    let m = p.m;
    let font = FontId::monospace(egui::TextStyle::Small.resolve(ui.style()).size);
    let fg = p.method(method);
    let text = ui
        .painter()
        .layout_no_wrap(short_method(method).to_string(), font.clone(), fg);
    let text_w = if compact {
        text.size().x
    } else {
        ui.painter()
            .layout_no_wrap(String::from("PATCH"), font, fg)
            .size()
            .x
    };
    let size = vec2(text_w + m.pad_chip * 2.0, text.size().y + m.gap_tight);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, corner(m.radius_sm), fg.gamma_multiply(0.14));
    ui.painter()
        .galley(rect.center() - text.size() / 2.0, text, fg);
    resp
}

/// A small rounded chip on the sunken surface, for a fact such as a time or a size.
pub fn chip(ui: &mut Ui, p: &Palette, text: &str, fg: Color32) -> Response {
    let m = p.m;
    egui::Frame::new()
        .fill(p.sunken)
        .corner_radius(corner(m.radius_control))
        .inner_margin(margin(m.pad_chip * 1.5, m.gap_tight / 2.0))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).color(fg).small()).selectable(false));
        })
        .response
}

/// A field with a search icon and, while it holds text, a clear button.
pub fn search_field(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
) -> Response {
    let m = p.m;
    p.frame_sunken()
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.gap_inline;
                icon(ui, Icon::Search, p.muted, m.icon_sm);
                let clear_w = if text.is_empty() {
                    0.0
                } else {
                    m.control_sm_h + m.gap_inline
                };
                let mut field = ui.add(
                    egui::TextEdit::singleline(text)
                        .id_salt(id_salt)
                        .hint_text(hint)
                        .frame(egui::Frame::new())
                        .desired_width((ui.available_width() - clear_w).max(0.0)),
                );
                if !text.is_empty()
                    && icon_button(ui, Icon::Close, p.muted, p.hover, "Clear the search").clicked()
                {
                    text.clear();
                    field.mark_changed();
                }
                field
            })
            .inner
        })
        .inner
}

/// A centred, muted note for a place with nothing to show yet.
pub fn empty_state(ui: &mut Ui, p: &Palette, glyph: Icon, title: &str, hint: &str) {
    let m = p.m;
    ui.vertical_centered(|ui| {
        ui.add_space(
            ((ui.available_height() - m.control_h * 3.0) * 0.36).clamp(0.0, m.gap_section * 10.0),
        );
        if ui.available_height() > m.control_h * 3.0 {
            icon(ui, glyph, p.muted, m.icon_md * 1.6);
        }
        ui.add_space(m.gap_item);
        ui.label(RichText::new(title).color(p.muted).strong());
        if !hint.is_empty() {
            ui.label(RichText::new(hint).color(p.muted).small());
        }
    });
}

/// The main action of a screen, on the accent fill. While `busy` it shows a spinner in place of
/// its label, keeps its width and cannot be clicked. It is as tall as [`secondary_button`], so the
/// two line up side by side.
pub fn primary_button(ui: &mut Ui, p: &Palette, label: &str, busy: bool) -> Response {
    accent_button(ui, p, label, busy, p.m.control_h)
}

/// A [`primary_button`] as tall as the request bar's URL field, for the Send button beside it.
pub fn send_button(ui: &mut Ui, p: &Palette, label: &str, busy: bool) -> Response {
    accent_button(ui, p, label, busy, p.m.control_h + p.m.gap_item)
}

fn accent_button(ui: &mut Ui, p: &Palette, label: &str, busy: bool, height: f32) -> Response {
    let m = p.m;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, p.on_accent);
    let w = (text.size().x + m.pad_control * 4.0).max(m.control_h * 3.0);
    let sense = if busy { Sense::hover() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), sense);
    let enabled = !busy && ui.is_enabled();
    let fill = if enabled && resp.is_pointer_button_down_on() {
        p.accent_pressed
    } else if enabled && resp.hovered() {
        p.accent_hover
    } else {
        p.accent
    };
    ui.painter()
        .rect_filled(rect, corner(m.radius_control), fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            corner(m.radius_control),
            egui::Stroke::new(1.0, p.accent_text),
            egui::StrokeKind::Outside,
        );
    }
    if busy {
        let spot = Rect::from_center_size(rect.center(), Vec2::splat(m.icon_sm));
        egui::Spinner::new()
            .size(m.icon_sm)
            .color(p.on_accent)
            .paint_at(ui, spot);
    } else {
        ui.painter()
            .galley(rect.center() - text.size() / 2.0, text, p.on_accent);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// A plain push button on the control surface, with an optional icon before its label.
pub fn secondary_button(ui: &mut Ui, p: &Palette, glyph: Option<Icon>, label: &str) -> Response {
    let m = p.m;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let icon_w = if glyph.is_some() {
        m.icon_sm + m.gap_inline
    } else {
        0.0
    };
    let content_w = icon_w + text.size().x;
    let (rect, resp) = ui.allocate_exact_size(
        vec2(content_w + m.pad_control * 3.0, m.control_h),
        Sense::click(),
    );
    let visuals = ui.style().interact(&resp);
    let (fill, stroke, fg) = (
        visuals.weak_bg_fill,
        visuals.bg_stroke,
        visuals.text_color(),
    );
    ui.painter().rect(
        rect,
        corner(m.radius_control),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let mut x = rect.center().x - content_w / 2.0;
    if let Some(g) = glyph {
        let spot = Rect::from_center_size(
            pos2(x + m.icon_sm / 2.0, rect.center().y),
            Vec2::splat(m.icon_sm),
        );
        paint(ui.painter(), &Env::of(ui), spot, g, fg);
        x += icon_w;
    }
    ui.painter()
        .galley(pos2(x, rect.center().y - text.size().y / 2.0), text, fg);
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// An editable table of key-value rows with enable boxes. A blank last row adds an entry.
/// Returns whether anything changed.
pub fn kv_table(
    ui: &mut Ui,
    palette: &Palette,
    id: &str,
    rows: &mut Vec<KeyValue>,
    key_hint: &str,
    value_hint: &str,
) -> bool {
    let mut changed = false;
    let mut remove: Option<usize> = None;
    let base = ui.make_persistent_id(id);
    let key_id = |i: usize| base.with(("k", i));
    let value_id = |i: usize| base.with(("v", i));
    let m = palette.m;
    let full = ui.available_width();
    // The checkbox, the remove button and the gaps between the four items of a row.
    let spacing = ui.spacing();
    let fixed = spacing.interact_size.y + m.control_sm_h + spacing.item_spacing.x * 3.0;
    let fields = (full - fixed).max(0.0);
    // Both fields shrink with the column instead of running past its edge.
    let key_w = (fields * 0.36)
        .clamp(m.control_h * 2.0, 260.0)
        .min(fields * 0.5);
    let value_w = (fields - key_w).max(0.0);
    let row_h = m.control_h;
    let offset = spacing.interact_size.y + spacing.item_spacing.x;
    let gap = spacing.item_spacing.x;
    let (header, _) = ui.allocate_exact_size(vec2(full, m.control_sm_h), Sense::hover());
    ui.painter()
        .rect_filled(header, corner(m.radius_sm), palette.chrome);
    let font = egui::TextStyle::Small.resolve(ui.style());
    for (x, label) in [(offset, "Key"), (offset + key_w + gap, "Value")] {
        ui.painter().text(
            pos2(header.left() + x + m.gap_tight, header.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            font.clone(),
            palette.muted,
        );
    }
    for (i, kv) in rows.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            changed |= ui.checkbox(&mut kv.enabled, "").changed();
            changed |= ui
                .add_sized(
                    [key_w, row_h],
                    egui::TextEdit::singleline(&mut kv.key)
                        .id(key_id(i))
                        .hint_text(key_hint),
                )
                .changed();
            changed |= ui
                .add_sized(
                    [value_w, row_h],
                    egui::TextEdit::singleline(&mut kv.value)
                        .id(value_id(i))
                        .hint_text(value_hint),
                )
                .changed();
            if icon_button(ui, Icon::Close, palette.muted, palette.hover, "Remove").clicked() {
                remove = Some(i);
            }
        });
    }
    let mut new_key = String::new();
    let mut new_value = String::new();
    let next = rows.len();
    ui.horizontal(|ui| {
        ui.add_space(offset);
        let k = ui.add_sized(
            [key_w, row_h],
            egui::TextEdit::singleline(&mut new_key)
                .id(base.with("new-k"))
                .hint_text(key_hint),
        );
        let v = ui.add_sized(
            [value_w, row_h],
            egui::TextEdit::singleline(&mut new_value)
                .id(base.with("new-v"))
                .hint_text(value_hint),
        );
        if k.changed() || v.changed() {
            rows.push(KeyValue::new(new_key.clone(), new_value.clone(), true));
            changed = true;
            // Keep typing in the row just added.
            let target = if k.changed() {
                key_id(next)
            } else {
                value_id(next)
            };
            ui.memory_mut(|m| m.request_focus(target));
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), target) {
                let end = egui::text::CCursor::new(usize::MAX / 2);
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), target);
            }
        }
    });
    if let Some(i) = remove {
        rows.remove(i);
        changed = true;
    }
    changed
}

/// Colours JSON text: keys, strings, numbers and literals.
#[must_use]
pub fn json_layout(text: &str, palette: &Palette, font: FontId, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let fmt = |color: Color32| TextFormat::simple(font.clone(), color);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let b = bytes[i];
        let color = if b == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            // A string followed by ':' is a key.
            let rest = text.get(i..).unwrap_or("");
            if rest.trim_start().starts_with(':') {
                palette.accent_text
            } else {
                palette.readable(palette.data_green)
            }
        } else if b == b'-' || b.is_ascii_digit() {
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            palette.readable(palette.data_blue)
        } else if b.is_ascii_alphabetic() {
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            palette.readable(palette.data_magenta)
        } else if b == b'{' && bytes.get(i + 1) == Some(&b'{') {
            // A {{variable}}.
            match text.get(i..).and_then(|r| r.find("}}")) {
                Some(end) => i += end + 2,
                None => i = bytes.len(),
            }
            palette.readable(palette.data_yellow)
        } else {
            // Advance one whole character.
            i += text
                .get(i..)
                .and_then(|r| r.chars().next())
                .map_or(1, char::len_utf8);
            palette.muted
        };
        if let Some(piece) = text.get(start..i) {
            job.append(piece, 0.0, fmt(color));
        } else {
            break;
        }
    }
    job
}

/// A multi-line code editor; JSON is coloured when `json` is set. Returns whether it changed.
pub fn code_editor(
    ui: &mut Ui,
    palette: &Palette,
    text: &mut String,
    json: bool,
    rows: usize,
    hint: &str,
) -> bool {
    let p = *palette;
    let mut layouter = move |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<Galley> {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let job = if json {
            json_layout(buf.as_str(), &p, font, wrap)
        } else {
            let mut job = LayoutJob::simple(buf.as_str().to_string(), font, p.text, wrap);
            job.wrap.max_width = wrap;
            job
        };
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    ui.add(
        egui::TextEdit::multiline(text)
            .code_editor()
            .hint_text(hint)
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .layouter(&mut layouter),
    )
    .changed()
}

/// Read-only text with JSON colouring, selectable for copying.
pub fn code_view(ui: &mut Ui, palette: &Palette, text: &str, json: bool) {
    let mut shown = text;
    code_editor_readonly(ui, palette, &mut shown, json);
}

fn code_editor_readonly(ui: &mut Ui, palette: &Palette, text: &mut &str, json: bool) {
    let p = *palette;
    let mut layouter = move |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<Galley> {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let job = if json {
            json_layout(buf.as_str(), &p, font, wrap)
        } else {
            LayoutJob::simple(buf.as_str().to_string(), font, p.text, wrap)
        };
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    ui.add(
        egui::TextEdit::multiline(text)
            .code_editor()
            .desired_width(f32::INFINITY)
            .frame(egui::Frame::new())
            .layouter(&mut layouter),
    );
}

/// A small filled label, e.g. a status code.
pub fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    let m = Metrics::of(ui);
    egui::Frame::new()
        .fill(bg)
        .corner_radius(corner(m.radius_sm))
        .inner_margin(margin(m.pad_chip, m.gap_tight / 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(fg).strong().monospace());
        });
}

/// A check or cross for a passed or failed check.
pub fn pass_mark(ui: &mut Ui, p: &Palette, passed: bool) {
    if passed {
        icon(ui, Icon::Check, p.good, p.m.icon_sm);
    } else {
        icon(ui, Icon::Cross, p.bad, p.m.icon_sm);
    }
}

/// The short form of an HTTP verb used where room is tight.
#[must_use]
pub fn short_method(m: &str) -> &str {
    match m {
        "DELETE" => "DEL",
        "OPTIONS" => "OPT",
        other => other,
    }
}

/// A human size: 512 B, 1.2 KB, 3.4 MB.
#[must_use]
pub fn human_size(bytes: usize) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }
}
