//! The events or messages of a stream, while it runs and afterwards.

use std::path::Path;

use apicraft_engine::StreamKind;
use craft::egui::{self, Align, Key, Layout, RichText, Ui};

use crate::live::{LiveRun, NOT_SENT, SENT, count};
use crate::state::RequestTab;
use crate::theme::{Palette, mono};
use crate::widgets::{badge, chip, code_view, human_size, secondary_button};

/// The most of one event that is shown: laying out more would hold up the window.
const DETAIL_BYTES: usize = 100 * 1024;

/// The stream of a run that is still going. False when it has none yet.
pub fn live(ui: &mut Ui, p: &Palette, tab: &mut RequestTab) -> bool {
    let (status, reason, protocol, events) = {
        let received = tab.live.received();
        let Some((status, reason, protocol)) = received.head.clone() else {
            return false;
        };
        let count = received.events.iter().filter(|e| e.name != NOT_SENT);
        (status, reason, protocol, count.count())
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = p.m.gap_inline;
        ui.add(egui::Spinner::new().size(p.m.icon_sm).color(p.muted));
        let c = p.status(status);
        badge(ui, &format!("{status} {reason}"), c, c.gamma_multiply(0.14));
        chip(ui, p, &protocol, p.muted);
        chip(ui, p, &count(events, tab.live.kind()), p.muted);
    });
    ui.separator();
    if tab.live.kind() == StreamKind::Messages {
        composer(ui, p, tab);
        ui.separator();
    }
    list(ui, p, &tab.live, &tab.path, true);
    true
}

/// A line to send on the open WebSocket.
fn composer(ui: &mut Ui, p: &Palette, tab: &mut RequestTab) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.set_max_height(p.m.control_h);
        let send = secondary_button(ui, p, None, "Send message").clicked();
        let size = egui::TextStyle::Body.resolve(ui.style()).size;
        let line = ui.add(
            egui::TextEdit::singleline(&mut tab.message)
                .id_salt("ws-message")
                .hint_text("Message, {{variables}} are filled in")
                .font(egui::FontId::monospace(size))
                .desired_width(ui.available_width()),
        );
        let enter = line.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if (send || enter) && !tab.message.is_empty() {
            tab.live.send(std::mem::take(&mut tab.message));
        }
        if enter {
            line.request_focus();
        }
    });
}

/// The rows of the events, and the one that is picked in full.
pub fn list(ui: &mut Ui, p: &Palette, run: &LiveRun, path: &Path, going_on: bool) {
    let id = egui::Id::unique(("events", path));
    let picked: Option<usize> = ui.data(|d| d.get_temp(id));
    let received = run.received();
    // The last run's pick may be past the end of this one.
    let picked = picked.filter(|i| *i < received.events.len());
    if received.events.is_empty() {
        let text = match (going_on, run.kind()) {
            (true, StreamKind::Events) => "Connected. Waiting for the first event…",
            (true, StreamKind::Messages) => "Connected. Waiting for the first message…",
            (false, StreamKind::Events) => "The stream had no events.",
            (false, StreamKind::Messages) => "No messages were sent or received.",
        };
        ui.label(RichText::new(text).color(p.muted));
        return;
    }
    let height = if picked.is_some() {
        ui.available_height() * 0.5
    } else {
        ui.available_height()
    };
    let mut now = picked;
    // Only the rows in view are laid out, however many there are.
    egui::ScrollArea::vertical()
        .id_salt(("events-rows", path))
        .auto_shrink([false, false])
        .max_height(height)
        .stick_to_bottom(true)
        .show_rows(ui, p.m.control_sm_h, received.rows.len(), |ui, range| {
            for i in range {
                let Some(row) = received.rows.get(i) else {
                    continue;
                };
                let on = picked == Some(i);
                let button = egui::Button::selectable(on, mono(row, p.text))
                    .truncate()
                    .min_size(egui::vec2(ui.available_width(), p.m.control_sm_h));
                if ui.add(button).clicked() {
                    now = (!on).then_some(i);
                }
            }
        });
    if let Some(event) = picked.and_then(|i| received.events.get(i)) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = p.m.gap_inline;
            let color = if run.kind() == StreamKind::Messages && event.name == NOT_SENT {
                p.bad
            } else {
                p.accent_text
            };
            chip(ui, p, &event.name, color);
            if let Some(id) = &event.id {
                chip(ui, p, &format!("id {id}"), p.muted);
            }
            chip(ui, p, &human_size(event.data.len()), p.muted);
        });
        let (text, json) = detail(
            &event.data,
            run.kind() == StreamKind::Events || event.name != SENT,
        );
        egui::ScrollArea::both()
            .id_salt(("events-detail", path))
            .auto_shrink([false, false])
            .show(ui, |ui| code_view(ui, p, &text, json));
    }
    if now != picked {
        ui.data_mut(|d| match now {
            Some(i) => {
                d.insert_temp(id, i);
            }
            None => d.remove::<usize>(id),
        });
    }
}

/// The data as shown, and whether it is JSON.
/// `in_body` says that the body of the response has the whole of it.
fn detail(data: &str, in_body: bool) -> (String, bool) {
    if data.len() > DETAIL_BYTES {
        let end = data.floor_char_boundary(DETAIL_BYTES);
        let more = if in_body {
            "… (the Body tab has all of it)"
        } else {
            "… (the rest is not shown)"
        };
        return (format!("{}\n{more}", &data[..end]), false);
    }
    let json = serde_json::from_str::<serde_json::Value>(data)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok());
    match json {
        Some(pretty) => (pretty, true),
        None => (data.to_string(), false),
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
