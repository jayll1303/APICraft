//! The row of open request tabs.

use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::icons::{Icon, icon_button};
use crate::state::Workbench;
use crate::theme::{Palette, corner, margin};
use crate::widgets::method_pill;

/// The row of open requests.
pub fn tab_strip(ui: &mut Ui, wb: &mut Workbench, p: &Palette, _req: &mut Requests) {
    let m = p.m;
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
                        .corner_radius({
                            let mut r = corner(m.radius_control);
                            r.sw = 0;
                            r.se = 0;
                            r
                        })
                        .inner_margin(margin(m.pad_control * 2.0, m.gap_tight))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let method = tab.draft.method.as_http_verb();
                                ui.spacing_mut().item_spacing.x = m.gap_inline;
                                method_pill(ui, p, method, true);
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
