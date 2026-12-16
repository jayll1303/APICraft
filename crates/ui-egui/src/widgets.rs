//! Small editors the workbench is built from: key-value tables, code editors with JSON colouring,
//! tab rows and badges.

use std::sync::Arc;

use apicraft_core::KeyValue;
use craft::egui::{
    self, Color32, FontId, Galley, RichText, TextBuffer, TextFormat, Ui, text::LayoutJob,
};

use crate::icons::{Icon, icon, icon_button};
use crate::theme::Palette;

/// A row of choices drawn as tabs; returns whether the selection changed.
pub fn tab_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    palette: &Palette,
    current: &mut T,
    items: &[(T, String)],
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (value, label) in items {
            let on = *current == *value;
            let text = if on {
                RichText::new(label).color(palette.accent_text).strong()
            } else {
                RichText::new(label).color(palette.muted)
            };
            let resp = ui.add(
                egui::Button::new(text)
                    .frame(false)
                    .min_size([0.0, 24.0].into()),
            );
            if on {
                let r = resp.rect;
                ui.painter().line_segment(
                    [r.left_bottom(), r.right_bottom()],
                    egui::Stroke::new(2.0, palette.accent),
                );
            }
            if resp.clicked() && !on {
                *current = *value;
                changed = true;
            }
            ui.add_space(8.0);
        }
    });
    changed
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
    let full = ui.available_width();
    let key_w = (full * 0.32).clamp(120.0, 260.0);
    let value_w = (full - key_w - 70.0).max(120.0);
    let row_h = 24.0;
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
        ui.add_space(ui.spacing().interact_size.y + ui.spacing().item_spacing.x);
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
    egui::Frame::new()
        .fill(bg)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(fg).strong().monospace());
        });
}

/// A check or cross for a passed or failed check.
pub fn pass_mark(ui: &mut Ui, p: &Palette, passed: bool) {
    if passed {
        icon(ui, Icon::Check, p.good, 14.0);
    } else {
        icon(ui, Icon::Cross, p.bad, 14.0);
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
