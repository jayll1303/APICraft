//! The status bar. Notices show as toasts, so the bar keeps the lasting facts.

use craft::egui::{Align, Layout, RichText, Ui};

use crate::state::Workbench;
use crate::theme::Palette;

/// The status bar text.
pub fn status_bar(ui: &mut Ui, wb: &Workbench, p: &Palette) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if wb.has_collection() {
            let vars = wb.session.runtime_vars().len();
            ui.label(
                RichText::new(format!(
                    "env: {} · runtime vars: {vars}",
                    wb.session.active_environment_name().unwrap_or("none")
                ))
                .color(p.muted)
                .small(),
            );
        }
    });
}
