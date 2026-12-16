//! The start screen, shown while no collection is open.

use std::path::PathBuf;

use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::state::Workbench;
use crate::theme::Palette;

/// The screen with no collection open.
pub fn start_screen(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("APICraft").size(32.0).strong().color(p.text));
        ui.label(
            RichText::new("Local-first API client for plain-text .bru collections").color(p.muted),
        );
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            let w = 360.0;
            ui.add_space(((ui.available_width() - w - 140.0) / 2.0).max(0.0));
            let field = ui.add(
                egui::TextEdit::singleline(&mut wb.open_path)
                    .hint_text("Path to a collection folder")
                    .desired_width(w),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Open").clicked() || enter {
                let path = PathBuf::from(wb.open_path.trim());
                wb.open_collection(path);
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - 330.0) / 2.0).max(0.0));
            if ui.button("Open collection folder…").clicked() {
                req.pick_open_folder = true;
            }
            if ui.button("New collection…").clicked() {
                req.pick_new_folder = true;
            }
        });
        if !wb.recent.is_empty() {
            ui.add_space(28.0);
            ui.label(RichText::new("Recent").color(p.muted).small());
            let recent = wb.recent.clone();
            for path in recent {
                let label = RichText::new(path.display().to_string()).color(p.accent_text);
                if ui.add(egui::Button::new(label).frame(false)).clicked() {
                    wb.open_collection(path);
                }
            }
        }
    });
}
