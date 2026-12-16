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

/// The body when a collection is open.
pub fn workbench(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(prefs::SIDEBAR_WIDTH)
        .size_range(prefs::SIDEBAR_RANGE)
        .frame(p.frame_chrome())
        .show(ui, |ui| sidebar::sidebar(ui, wb, p, req));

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
    // width is known, then leave it to the user.
    if !wb.response_sized && avail > 700.0 {
        response = response.exact_size((avail * 0.46).round());
        wb.response_sized = true;
    }
    response
        .frame(p.frame_panel())
        .show(ui, |ui| response::response_panel(ui, wb, p, req));
    egui::CentralPanel::default()
        .frame(p.frame_panel())
        .show(ui, |ui| request::request_sections(ui, wb, p, req));
}
