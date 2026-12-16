//! Drawing the workbench: start screen, collection sidebar, request editor, response viewer and
//! status bar, one module per screen region. Views change the [`Workbench`] only through its
//! methods, which dispatch engine commands, and say what the app shell must do through
//! [`Requests`].
//!
//! Every region's entry point takes `(ui, workbench, palette, requests)`, so regions can change
//! independently of the layout that places them.

mod request;
mod response;
mod sidebar;
mod start;
mod status;
mod tabs;

use std::path::PathBuf;

use apicraft_core::HttpMethod;
use craft::egui::{self, Ui};

use crate::icons::Icon;
use crate::prefs;
use crate::state::{Dialog, Workbench};
use crate::theme::Palette;
use crate::widgets::{empty_state, secondary_button};

pub use start::start_screen;
pub use status::status_bar;

/// What a view asks the shell to do after the pass.
#[derive(Debug, Default)]
pub struct Requests {
    pub send: bool,
    pub pick_open_folder: bool,
    pub pick_new_folder: bool,
    pub copy: Option<String>,
}

/// Below this window width the layout may still be settling, so panel widths are neither
/// sized from it nor saved.
const SETTLED_WIDTH: f32 = 700.0;

/// Whether a panel width the user may have dragged differs enough from the saved one to save
/// it. Nothing is saved while a pointer button is held, so a drag saves once, at its end.
fn width_changed(ui: &Ui, saved: Option<f32>, now: f32) -> bool {
    now.is_finite()
        && saved.is_none_or(|s| (s - now).abs() > 0.5)
        && !ui.input(|i| i.pointer.any_down())
}

/// The body when a collection is open.
pub fn workbench(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let settled = ui.available_width() > SETTLED_WIDTH;
    let side = egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(wb.prefs.sidebar_width)
        .size_range(prefs::SIDEBAR_RANGE)
        .frame(p.frame_chrome())
        .show(ui, |ui| sidebar::sidebar(ui, wb, p, req));
    let side_w = side.response.rect.width();
    if settled
        && prefs::SIDEBAR_RANGE.contains(&side_w)
        && width_changed(ui, Some(wb.prefs.sidebar_width), side_w)
    {
        wb.prefs.sidebar_width = side_w;
    }

    if wb.tabs.is_empty() {
        egui::CentralPanel::default()
            .frame(p.frame_panel())
            .show(ui, |ui| {
                empty_state(
                    ui,
                    p,
                    Icon::FolderOpen,
                    "No request open",
                    "Pick a request on the left, or start a new one.",
                );
                ui.add_space(p.m.gap_item);
                ui.vertical_centered(|ui| {
                    if secondary_button(ui, p, Some(Icon::Plus), "New request").clicked() {
                        wb.dialog = Some(Dialog::NewRequest {
                            folder: PathBuf::new(),
                            name: String::new(),
                            method: HttpMethod::Get,
                            url: String::new(),
                        });
                    }
                });
            });
        return;
    }

    let mut strip = p.frame_chrome();
    strip.inner_margin.bottom = 0;
    egui::Panel::top("tabs")
        .frame(strip)
        .show(ui, |ui| tabs::tab_strip(ui, wb, p, req));
    egui::Panel::top("request-bar")
        .frame(p.frame_panel())
        .show(ui, |ui| request::request_bar(ui, wb, p, req));
    let avail = ui.available_width();
    let mut response = egui::Panel::right("response")
        .resizable(true)
        .size_range(prefs::RESPONSE_MIN..=f32::INFINITY);
    // The first frames can be laid out narrower than the window; size the pane once the real
    // width is known (the saved width, or a share of the window), then leave it to the user.
    let sized_before = wb.response_sized;
    if !wb.response_sized && avail > SETTLED_WIDTH {
        let wanted = wb
            .prefs
            .response_width
            .unwrap_or((avail * 0.46).round())
            .min(avail - prefs::RESPONSE_MIN)
            .max(prefs::RESPONSE_MIN);
        response = response.exact_size(wanted);
        wb.response_sized = true;
    }
    let shown = response
        .frame(p.frame_panel())
        .show(ui, |ui| response::response_panel(ui, wb, p, req));
    let response_w = shown.response.rect.width();
    if sized_before && width_changed(ui, wb.prefs.response_width, response_w) {
        wb.prefs.response_width = Some(response_w);
    }
    egui::CentralPanel::default()
        .frame(p.frame_panel())
        .show(ui, |ui| request::request_sections(ui, wb, p, req));
}
