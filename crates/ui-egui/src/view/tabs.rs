//! The row of open request tabs.

use craft::egui::{self, RichText, Sense, Ui, UiBuilder, Vec2, pos2};

use super::Requests;
use crate::icons::{Icon, icon_button};
use crate::state::{Dialog, RequestTab, Workbench};
use crate::theme::{Palette, corner, margin};
use crate::widgets::{method_pill, secondary_button};

/// What a tab shows in its trailing slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trailing {
    Close,
    Unsaved,
    Blank,
}

/// The trailing slot of a tab: the close button while the pointer is over the tab, otherwise
/// the unsaved dot for an edited request, otherwise the close button on the active tab and
/// nothing elsewhere. The slot always keeps its size, so tabs never shift.
fn trailing(hovered: bool, active: bool, dirty: bool) -> Trailing {
    if hovered {
        Trailing::Close
    } else if dirty {
        Trailing::Unsaved
    } else if active {
        Trailing::Close
    } else {
        Trailing::Blank
    }
}

/// A tab's face: its fill, method, title and trailing slot. Returns whether close was clicked.
fn tab_body(ui: &mut Ui, p: &Palette, tab: &RequestTab, on: bool, hovered: bool) -> bool {
    let m = p.m;
    let dirty = tab.is_dirty();
    let fill = if on {
        p.panel
    } else if hovered {
        p.hover
    } else {
        p.chrome
    };
    let mut radius = corner(m.radius_control);
    radius.sw = 0;
    radius.se = 0;
    let mut close = false;
    egui::Frame::new()
        .fill(fill)
        .corner_radius(radius)
        .inner_margin(margin(m.pad_control * 1.5, m.gap_tight))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.gap_inline;
                method_pill(ui, p, tab.draft.method.as_http_verb(), true);
                let fg = if on { p.text } else { p.muted };
                ui.scope(|ui| {
                    ui.set_max_width(m.control_h * 7.0);
                    ui.add(
                        egui::Label::new(RichText::new(tab.title()).color(fg))
                            .truncate()
                            .selectable(false),
                    );
                });
                let slot = Vec2::splat(m.control_sm_h);
                match trailing(hovered, on, dirty) {
                    Trailing::Close => {
                        let tip = if dirty {
                            "Close (unsaved changes are dropped)"
                        } else {
                            "Close (Ctrl+W)"
                        };
                        close = icon_button(ui, Icon::Close, p.muted, p.hover, tip).clicked();
                    }
                    Trailing::Unsaved => {
                        let (rect, resp) = ui.allocate_exact_size(slot, Sense::hover());
                        let dot = if on { p.accent } else { p.muted };
                        let r = (m.icon_sm * 0.375).round() / 2.0;
                        ui.painter().circle_filled(rect.center(), r, dot);
                        resp.on_hover_text("Unsaved changes");
                    }
                    Trailing::Blank => {
                        ui.allocate_exact_size(slot, Sense::hover());
                    }
                }
            });
        });
    close
}

/// The row of open requests.
pub fn tab_strip(ui: &mut Ui, wb: &mut Workbench, p: &Palette, _req: &mut Requests) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let dirty = wb.active().is_some_and(RequestTab::is_dirty);
            if ui
                .add_enabled_ui(dirty, |ui| secondary_button(ui, p, None, "Save"))
                .inner
                .on_hover_text("Save changes to disk (Ctrl+S)")
                .on_disabled_hover_text("No unsaved changes")
                .clicked()
            {
                wb.save_active();
            }
            if icon_button(ui, Icon::Plus, p.text, p.hover, "New request").clicked() {
                wb.dialog = Some(Dialog::new_request(Default::default()));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                open_tabs(ui, wb, p)
            });
        });
    });
}

fn open_tabs(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let m = p.m;
    let mut close: Option<usize> = None;
    let mut activate: Option<usize> = None;
    egui::ScrollArea::horizontal()
        .id_salt("tabs")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = m.gap_tight;
                for (i, tab) in wb.tabs.iter().enumerate() {
                    let on = wb.active_tab == Some(i);
                    let scope = ui.scope_builder(
                        UiBuilder::new()
                            .id_salt(("request-tab", &tab.path))
                            .sense(Sense::click()),
                        |ui| {
                            // The pointer test uses the tab's rectangle from the last pass,
                            // so the slot can change before anything is drawn.
                            let hovered = ui.response().contains_pointer();
                            if tab_body(ui, p, tab, on, hovered) {
                                close = Some(i);
                            }
                        },
                    );
                    let rect = scope.response.rect;
                    if on {
                        let key = ui.make_persistent_id("selected-tab");
                        let active = ui.make_persistent_id(&tab.path);
                        if ui.data(|d| d.get_temp::<egui::Id>(key)) != Some(active) {
                            scope.response.scroll_to_me(Some(egui::Align::Center));
                            ui.data_mut(|d| d.insert_temp(key, active));
                        }
                        let y = rect.top() + 1.0;
                        ui.painter().line_segment(
                            [pos2(rect.left(), y), pos2(rect.right(), y)],
                            egui::Stroke::new(2.0, p.accent),
                        );
                    }
                    let resp = scope
                        .response
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.middle_clicked() {
                        close = Some(i);
                    } else if resp.clicked() {
                        activate = Some(i);
                    }
                }
            });
        });
    if let Some(i) = close {
        wb.close_tab(i);
    } else if let Some(i) = activate {
        wb.active_tab = Some(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_a_tab_offers_close_even_when_unsaved() {
        assert_eq!(trailing(true, false, true), Trailing::Close);
        assert_eq!(trailing(true, false, false), Trailing::Close);
    }

    #[test]
    fn an_unsaved_tab_shows_its_dot_until_hovered() {
        assert_eq!(trailing(false, false, true), Trailing::Unsaved);
        assert_eq!(trailing(false, true, true), Trailing::Unsaved);
    }

    #[test]
    fn a_clean_tab_shows_close_only_when_active() {
        assert_eq!(trailing(false, true, false), Trailing::Close);
        assert_eq!(trailing(false, false, false), Trailing::Blank);
    }
}
