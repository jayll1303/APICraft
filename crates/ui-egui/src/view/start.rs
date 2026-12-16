//! The start screen, shown while no collection is open: the main actions, a path field and the
//! recent collections.

use std::path::{Path, PathBuf};

use craft::egui::{self, Align, Layout, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};
use craft::ui::runtime::env::Env;

use super::Requests;
use crate::icons::{Icon, icon_button, paint as paint_icon};
use crate::state::Workbench;
use crate::theme::{Palette, corner};
use crate::widgets::{primary_button, secondary_button};

/// The widest the start card grows on a large window.
const CARD_WIDTH: f32 = 560.0;

/// What the user did with one recent row.
enum RecentAction {
    Open,
    Forget,
}

/// The folder's own name, or the whole path when it has none (a drive root).
fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// One recent collection: its folder name over its full path, with a button that forgets it.
/// A folder that no longer exists is shown as unavailable and cannot be opened.
fn recent_row(ui: &mut Ui, p: &Palette, path: &str) -> Option<RecentAction> {
    let m = p.m;
    let folder = Path::new(path);
    let available = folder.is_dir();
    let small = egui::TextStyle::Small.resolve(ui.style());
    let body = egui::TextStyle::Body.resolve(ui.style());
    let height = body.size + small.size + m.gap_tight * 2.0 + m.pad_control;
    let sense = if available {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    if available && resp.hovered() {
        ui.painter()
            .rect_filled(rect, corner(m.radius_control), p.hover);
    }
    let left = rect.left() + m.pad_control;
    let glyph = Rect::from_center_size(
        pos2(left + m.icon_md / 2.0, rect.center().y),
        Vec2::splat(m.icon_md),
    );
    let tone = if available { p.muted } else { p.faint };
    paint_icon(ui.painter(), &Env::of(ui), glyph, Icon::FolderOpen, tone);

    let close_w = m.control_sm_h + m.pad_control;
    let text_left = left + m.icon_md + m.gap_item;
    let text_top = rect.center().y - (body.size + small.size + m.gap_tight) / 2.0;
    let text_rect = Rect::from_min_max(
        pos2(text_left, text_top),
        pos2((rect.right() - close_w).max(text_left), rect.bottom()),
    );
    let title = folder_name(folder);
    let title_color = if available { p.text } else { p.faint };
    let detail = if available {
        path.to_string()
    } else {
        format!("{path}  ·  folder not found")
    };
    let mut text_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    text_ui.spacing_mut().item_spacing.y = m.gap_tight / 2.0;
    text_ui.add(
        egui::Label::new(RichText::new(&title).strong().color(title_color))
            .truncate()
            .selectable(false),
    );
    text_ui.add(
        egui::Label::new(RichText::new(detail).small().color(p.muted))
            .truncate()
            .selectable(false),
    );

    let close_rect = Rect::from_min_max(pos2(rect.right() - close_w, rect.top()), rect.max);
    let mut close_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(close_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    if icon_button(
        &mut close_ui,
        Icon::Close,
        p.muted,
        p.hover,
        "Remove from this list (the folder stays on disk)",
    )
    .clicked()
    {
        return Some(RecentAction::Forget);
    }

    let resp = if available {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Open this collection")
    } else {
        resp.on_hover_text("This folder was moved or deleted")
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, available, &title));
    (available && resp.clicked()).then_some(RecentAction::Open)
}

/// The screen with no collection open.
pub fn start_screen(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let m = p.m;
    egui::ScrollArea::vertical()
        .id_salt("start")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space((ui.available_height() * 0.14).min(m.gap_section * 7.0));
            ui.vertical_centered(|ui| {
                let width = CARD_WIDTH
                    .min(ui.available_width() - m.gap_section * 6.0)
                    .max(0.0);
                p.frame_raised().show(ui, |ui| {
                    ui.set_width(width);
                    ui.with_layout(Layout::top_down(Align::Min), |ui| card(ui, wb, p, req));
                });
            });
            ui.add_space(m.gap_section * 2.0);
        });
}

/// The start card's content.
fn card(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let m = p.m;
    ui.horizontal(|ui| {
        crate::icons::icon(ui, Icon::Environments, p.accent_text, m.control_h);
        ui.label(
            RichText::new("APICraft")
                .size(m.control_h)
                .strong()
                .color(p.text),
        );
    });
    ui.add_space(m.gap_inline);
    ui.label(
        RichText::new("Open a local collection or create a folder for your requests.")
            .color(p.muted),
    );
    ui.add_space(m.gap_section * 2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_item;
        if primary_button(ui, p, "Open folder…", false).clicked() {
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
                .hint_text("Paste a collection folder path")
                .desired_width((ui.available_width() - m.control_h * 3.0).max(0.0)),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = wb.open_path.trim().to_string();
        if (secondary_button(ui, p, None, "Open").clicked() || enter) && !typed.is_empty() {
            wb.open_collection(PathBuf::from(typed));
        }
    });

    ui.add_space(m.gap_section * 2.0);
    ui.separator();
    ui.label(RichText::new("Recent collections").color(p.text).strong());
    ui.add_space(m.gap_tight);
    let recent = wb.prefs.recent.clone();
    if recent.is_empty() {
        ui.label(RichText::new("Folders you open will appear here.").color(p.muted));
        return;
    }
    ui.spacing_mut().item_spacing.y = m.gap_tight;
    for path in &recent {
        match recent_row(ui, p, path) {
            Some(RecentAction::Open) => {
                // A folder that fails to open stays listed; the engine's reason shows as a toast.
                wb.open_collection(PathBuf::from(path));
                break;
            }
            Some(RecentAction::Forget) => {
                wb.forget_recent(path);
                break;
            }
            None => {}
        }
    }
}
