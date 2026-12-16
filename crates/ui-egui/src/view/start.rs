//! The start screen, shown while no collection is open.

use std::path::PathBuf;

use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::icons::Icon;
use crate::state::Workbench;
use crate::theme::Palette;
use crate::widgets::{primary_button, secondary_button};

/// The widest the start card grows on a large window.
const CARD_WIDTH: f32 = 520.0;

/// The screen with no collection open.
pub fn start_screen(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let m = p.m;
    ui.add_space(m.gap_section * 4.0);
    ui.vertical_centered(|ui| {
        let width = CARD_WIDTH
            .min(ui.available_width() - m.gap_section * 6.0)
            .max(0.0);
        p.frame_raised().show(ui, |ui| {
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("APICraft").size(32.0).strong().color(p.text));
                ui.label(
                    RichText::new("Local-first API client for plain-text .bru collections")
                        .color(p.muted),
                );
            });
            ui.add_space(m.gap_section * 2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.gap_item;
                if secondary_button(ui, p, Some(Icon::FolderOpen), "Open collection folder…")
                    .clicked()
                {
                    req.pick_open_folder = true;
                }
                if secondary_button(ui, p, Some(Icon::NewFolder), "New collection…").clicked() {
                    req.pick_new_folder = true;
                }
            });
            ui.add_space(m.gap_item);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.gap_item;
                let field = ui.add(
                    egui::TextEdit::singleline(&mut wb.open_path)
                        .hint_text("Path to a collection folder")
                        .desired_width((ui.available_width() - m.control_h * 3.0).max(0.0)),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if primary_button(ui, p, "Open", false).clicked() || enter {
                    let path = PathBuf::from(wb.open_path.trim());
                    wb.open_collection(path);
                }
            });
            let recent = wb.prefs.recent_paths();
            if !recent.is_empty() {
                ui.add_space(m.gap_section * 2.0);
                ui.label(RichText::new("Recent collections").color(p.muted).small());
                for path in recent {
                    let label = RichText::new(path.display().to_string()).color(p.accent_text);
                    if ui.add(egui::Button::new(label).frame(false)).clicked() {
                        wb.open_collection(path);
                    }
                }
            }
        });
    });
}
