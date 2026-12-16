//! The row of open request tabs.

use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::icons::{Icon, icon_button};
use crate::state::Workbench;
use crate::theme::{Palette, mono};
use crate::widgets::short_method;

/// The row of open requests.
pub fn tab_strip(ui: &mut Ui, wb: &mut Workbench, p: &Palette, _req: &mut Requests) {
    let mut close: Option<usize> = None;
    egui::ScrollArea::horizontal()
        .id_salt("tabs")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, tab) in wb.tabs.iter().enumerate() {
                    let on = wb.active_tab == Some(i);
                    let fill = if on { p.panel } else { p.chrome };
                    egui::Frame::new()
                        .fill(fill)
                        .corner_radius(egui::CornerRadius {
                            nw: 6,
                            ne: 6,
                            sw: 0,
                            se: 0,
                        })
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let method = tab.draft.method.as_http_verb();
                                ui.label(mono(short_method(method), p.method(method)).small());
                                let mut title = RichText::new(tab.title()).color(if on {
                                    p.text
                                } else {
                                    p.muted
                                });
                                if tab.is_dirty() {
                                    title = title.italics();
                                }
                                if ui
                                    .add(egui::Label::new(title).sense(egui::Sense::click()))
                                    .clicked()
                                {
                                    wb.active_tab = Some(i);
                                }
                                let x = if tab.is_dirty() {
                                    Icon::Dot
                                } else {
                                    Icon::Close
                                };
                                if icon_button(ui, x, p.muted, p.hover, "Close").clicked() {
                                    close = Some(i);
                                }
                            });
                        });
                }
            });
        });
    if let Some(i) = close {
        wb.close_tab(i);
    }
}
