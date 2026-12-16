//! The status bar. Notices show as toasts, so the bar keeps the lasting facts: the progress of a
//! collection run on the left, the environment and the runtime variables on the right.

use craft::egui::{self, Align, Layout, RichText, Ui};

use crate::state::Workbench;
use crate::theme::Palette;
use crate::widgets::chip;

/// The status bar.
pub fn status_bar(ui: &mut Ui, wb: &Workbench, p: &Palette) {
    let m = p.m;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_inline;
        ui.add_space(m.pad_control);
        if let Some((done, total)) = wb.runner_progress() {
            ui.add(egui::Spinner::new().size(m.icon_sm).color(p.accent));
            ui.label(
                RichText::new(format!("Running {done}/{total}"))
                    .color(p.text)
                    .small(),
            );
        } else if let Some(tab) = wb.active() {
            let label = if tab.is_dirty() {
                "Unsaved changes"
            } else {
                "Saved"
            };
            let tone = if tab.is_dirty() { p.warn } else { p.muted };
            ui.label(RichText::new(label).small().color(tone));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = m.gap_inline;
            ui.add_space(m.pad_control);
            if !wb.has_collection() {
                return;
            }
            let vars = wb.session.runtime_vars().len();
            let noun = if vars == 1 { "variable" } else { "variables" };
            chip(ui, p, &format!("{vars} runtime {noun}"), p.muted)
                .on_hover_text("Values set by scripts and checks during this session");
            let env = wb.session.active_environment_name();
            let (text, fg) = match env {
                Some(name) => (name.to_string(), p.text),
                None => (String::from("No environment"), p.muted),
            };
            chip(ui, p, &text, fg).on_hover_text("The environment requests run with");
        });
    });
}
