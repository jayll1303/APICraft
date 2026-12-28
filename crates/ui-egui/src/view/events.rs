//! The events of a stream, while it runs and afterwards.

use std::path::Path;

use craft::egui::{self, RichText, Ui};

use crate::live::{LiveRun, count};
use crate::state::RequestTab;
use crate::theme::{Palette, mono};
use crate::widgets::{badge, chip, code_view, human_size};

/// The most of one event that is shown: laying out more would hold up the window.
const DETAIL_BYTES: usize = 100 * 1024;

/// The stream of a run that is still going. False when it has none yet.
pub fn live(ui: &mut Ui, p: &Palette, tab: &RequestTab) -> bool {
    let (status, reason, protocol, events) = {
        let received = tab.live.received();
        let Some((status, reason, protocol)) = received.head.clone() else {
            return false;
        };
        (status, reason, protocol, received.events.len())
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = p.m.gap_inline;
        ui.add(egui::Spinner::new().size(p.m.icon_sm).color(p.muted));
        let c = p.status(status);
        badge(ui, &format!("{status} {reason}"), c, c.gamma_multiply(0.14));
        chip(ui, p, &protocol, p.muted);
        chip(ui, p, &count(events), p.muted);
    });
    ui.separator();
    list(ui, p, &tab.live, &tab.path, true);
    true
}

/// The rows of the events, and the one that is picked in full.
pub fn list(ui: &mut Ui, p: &Palette, run: &LiveRun, path: &Path, going_on: bool) {
    let id = egui::Id::unique(("events", path));
    let picked: Option<usize> = ui.data(|d| d.get_temp(id));
    let received = run.received();
    // The last run's pick may be past the end of this one.
    let picked = picked.filter(|i| *i < received.events.len());
    if received.events.is_empty() {
        let text = if going_on {
            "Connected. Waiting for the first event…"
        } else {
            "The stream had no events."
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
            chip(
                ui,
                p,
                event.event.as_deref().unwrap_or("message"),
                p.accent_text,
            );
            if let Some(id) = &event.id {
                chip(ui, p, &format!("id {id}"), p.muted);
            }
            chip(ui, p, &human_size(event.data.len()), p.muted);
        });
        let (text, json) = detail(&event.data);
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
fn detail(data: &str) -> (String, bool) {
    if data.len() > DETAIL_BYTES {
        let end = data.floor_char_boundary(DETAIL_BYTES);
        return (
            format!("{}\n… (the Body tab has all of it)", &data[..end]),
            false,
        );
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
