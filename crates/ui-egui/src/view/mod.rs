//! Drawing the workbench: start screen, collection sidebar, request editor, response viewer and
//! status bar, one module per screen region. Views change the [`Workbench`] only through its
//! methods, which dispatch engine commands, and say what the app shell must do through
//! [`Requests`].
//!
//! Every region's entry point takes `(ui, workbench, palette, requests)`, so regions can change
//! independently of the layout that places them.

mod events;
mod oauth;
mod request;
mod response;
mod sidebar;
mod start;
mod status;
mod tabs;

use std::path::PathBuf;

use craft::egui::{self, Ui};

use crate::icons::Icon;
use crate::prefs;
use crate::state::{Dialog, Workbench};
use crate::theme::Palette;
use crate::widgets::{empty_state, primary_button};

pub use start::start_screen;
pub use status::status_bar;

/// What a view asks the shell to do after the pass.
#[derive(Debug, Default)]
pub struct Requests {
    pub send: bool,
    /// Stop the run of the open request.
    pub stop: bool,
    /// Get an OAuth 2 token for the open request.
    pub login: bool,
    pub pick_open_folder: bool,
    pub pick_new_folder: bool,
    pub pick_import: bool,
    pub copy: Option<String>,
}

// At the minimum desktop size, keep the URL and parameter fields usable.
const EDITOR_MIN: f32 = 480.0;
const RESULT_MIN: f32 = 360.0;

fn sidebar_limit(width: f32) -> f32 {
    (width - EDITOR_MIN).clamp(*prefs::SIDEBAR_RANGE.start(), *prefs::SIDEBAR_RANGE.end())
}

fn result_width(available: f32, preferred: Option<f32>) -> Option<f32> {
    let max = available - EDITOR_MIN;
    (max >= RESULT_MIN).then(|| {
        preferred
            .unwrap_or((available * 0.44).round())
            .clamp(RESULT_MIN, max)
    })
}

/// Whether a panel width the user may have dragged differs enough from the saved one to save
/// it. Nothing is saved while a pointer button is held, so a drag saves once, at its end.
fn width_changed(ui: &Ui, saved: Option<f32>, now: f32) -> bool {
    now.is_finite()
        && saved.is_none_or(|s| (s - now).abs() > 0.5)
        && !ui.input(|i| i.pointer.any_down())
}

/// The body when a collection is open.
pub fn workbench(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let max_side = sidebar_limit(ui.available_width());
    let side = egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(wb.prefs.sidebar_width)
        .size_range(*prefs::SIDEBAR_RANGE.start()..=max_side)
        .frame(p.frame_chrome())
        .show(ui, |ui| sidebar::sidebar(ui, wb, p, req));
    let side_w = side.response.rect.width();
    if (side_w < max_side || wb.prefs.sidebar_width <= max_side)
        && ui.available_width() >= EDITOR_MIN - 1.0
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
                    if wb
                        .session
                        .active_collection()
                        .is_some_and(|c| c.items.is_empty())
                    {
                        "Create your first request"
                    } else {
                        "Choose a request"
                    },
                    "Open a request from the sidebar or create one in this collection.",
                );
                ui.add_space(p.m.gap_item);
                ui.vertical_centered(|ui| {
                    if primary_button(ui, p, "New request", false).clicked() {
                        wb.dialog = Some(Dialog::new_request(PathBuf::new()));
                    }
                });
            });
        return;
    }

    let mut strip = p.frame_chrome();
    strip.inner_margin.top = p.m.gap_tight as i8;
    strip.inner_margin.bottom = 0;
    egui::Panel::top("tabs")
        .frame(strip)
        .show(ui, |ui| tabs::tab_strip(ui, wb, p, req));
    egui::Panel::top("request-bar")
        .frame(p.frame_panel())
        .show(ui, |ui| request::request_bar(ui, wb, p, req));
    let avail = ui.available_width();
    if let Some(wanted) = result_width(avail, wb.prefs.response_width) {
        let max = avail - EDITOR_MIN;
        let mut response = egui::Panel::right("response")
            .resizable(true)
            .size_range(RESULT_MIN..=max);
        if !wb.response_sized {
            response = response.exact_size(wanted);
        }
        let shown = response
            .frame(p.frame_panel())
            .show(ui, |ui| response::response_panel(ui, wb, p, req));
        let width = shown.response.rect.width();
        if wb.response_sized
            && width_changed(ui, wb.prefs.response_width, width)
            && (width < max || wb.prefs.response_width.is_none_or(|w| w <= max))
        {
            wb.prefs.response_width = Some(width);
        }
        wb.response_sized = true;
    } else {
        wb.response_sized = false;
        let height = ui.available_height();
        // Reserve the summary, section row, find controls and several body lines
        // even before the first response, so sending does not move the divider.
        let min_result = (p.m.control_h * 7.0).min(height * 0.53);
        egui::Panel::bottom("response-stacked")
            .resizable(true)
            .default_size(height * 0.46)
            .size_range(min_result..=(height - 155.0).max(min_result))
            .frame(p.frame_panel())
            .show(ui, |ui| response::response_panel(ui, wb, p, req));
    }
    egui::CentralPanel::default()
        .frame(p.frame_panel())
        .show(ui, |ui| request::request_sections(ui, wb, p, req));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_the_workbench_keeps_the_draft_and_wide_layout() {
        let mut wb = Workbench::new();
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/sample-collection");
        assert!(wb.open_collection(sample));
        if let Some(tab) = wb.active_mut() {
            tab.draft.url.push_str("?page=1");
        }
        let ctx = egui::Context::default();
        wb.prefs.response_width = Some(440.0);
        for width in [1280.0, 820.0, 1280.0] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 460.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let p = crate::theme::apply(ui);
                workbench(ui, &mut wb, &p, &mut Requests::default());
            });
            // This test exercises layout without a GPU texture consumer.
            output.textures_delta.clear();
            assert_eq!(wb.response_sized, width > 820.0);
            assert_eq!(wb.prefs.response_width, Some(440.0));
            assert!(
                wb.active()
                    .is_some_and(|tab| tab.is_dirty() && tab.draft.url.ends_with("?page=1"))
            );
        }
    }

    #[test]
    fn compact_windows_keep_the_editor_and_stack_the_result() {
        let remaining = 820.0 - sidebar_limit(820.0);
        assert_eq!(remaining, EDITOR_MIN);
        assert_eq!(result_width(remaining, Some(580.0)), None);
        assert_eq!(result_width(EDITOR_MIN + RESULT_MIN - 1.0, None), None);
    }

    #[test]
    fn wide_split_respects_both_panes_and_saved_width() {
        assert_eq!(result_width(840.0, None), Some(360.0));
        assert_eq!(result_width(1010.0, Some(410.0)), Some(410.0));
        assert_eq!(result_width(1010.0, Some(800.0)), Some(530.0));
        assert_eq!(result_width(1010.0, Some(260.0)), Some(360.0));
    }
}
