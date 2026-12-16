//! The collection sidebar: environment picker, filter and the request tree.

use std::path::{Path, PathBuf};

use apicraft_core::HttpMethod;
use craft::egui::{self, Align, Layout, RichText, Ui};

use super::Requests;
use crate::icons::{Icon, icon_button, paint as paint_icon};
use crate::state::{Dialog, Workbench};
use crate::theme::{Palette, mono};
use crate::widgets::short_method;

/// The environment picker and collection actions above the tree.
fn sidebar_header(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let Some(col) = wb.session.active_collection() else {
        return;
    };
    let name = col.name.clone();
    let envs: Vec<String> = col.environments.iter().map(|e| e.name.clone()).collect();
    let active = wb.session.active_environment_name().map(str::to_string);

    ui.horizontal(|ui| {
        ui.label(RichText::new(name).strong().size(15.0).color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = icon_button(ui, Icon::More, p.text, p.hover, "Collection actions");
            egui::Popup::menu(&more).show(|ui| {
                if ui.button("New request").clicked() {
                    wb.dialog = Some(Dialog::NewRequest {
                        folder: PathBuf::new(),
                        name: String::new(),
                        method: HttpMethod::Get,
                        url: String::new(),
                    });
                }
                if ui.button("New folder").clicked() {
                    wb.dialog = Some(Dialog::NewFolder {
                        parent: PathBuf::new(),
                        name: String::new(),
                    });
                }
                ui.separator();
                if ui.button("Run collection").clicked() {
                    wb.run_collection(None);
                }
                if ui.button("History").clicked() {
                    wb.dialog = Some(Dialog::History);
                }
                if ui.button("Reload from disk").clicked() {
                    wb.reload();
                }
                if ui.button("About APICraft").clicked() {
                    wb.dialog = Some(Dialog::About);
                }
                ui.separator();
                if ui.button("Close collection").clicked() {
                    wb.close_collection();
                }
            });
        });
    });
    ui.horizontal(|ui| {
        let shown = active
            .clone()
            .unwrap_or_else(|| String::from("No environment"));
        let mut picked = active.clone();
        egui::ComboBox::from_id_salt("env-select")
            .selected_text(shown)
            .width(ui.available_width() - 34.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut picked, None, "No environment");
                for e in &envs {
                    ui.selectable_value(&mut picked, Some(e.clone()), e);
                }
            });
        if picked != active {
            wb.select_environment(picked);
        }
        if icon_button(ui, Icon::Gear, p.text, p.hover, "Edit environments").clicked() {
            wb.dialog = Some(Dialog::Environments {
                selected: wb.session.active_environment_name().map(str::to_string),
                new_env: String::new(),
                new_key: String::new(),
                new_value: String::new(),
                new_secret: false,
            });
        }
    });
    ui.add(
        egui::TextEdit::singleline(&mut wb.filter)
            .hint_text("Filter requests")
            .desired_width(f32::INFINITY),
    );
}

/// One entry of the request tree.
#[derive(Debug, Clone)]
struct Leaf {
    path: PathBuf,
    name: String,
    method: String,
}

fn folder_children(folders: &[PathBuf], parent: &Path) -> Vec<PathBuf> {
    folders
        .iter()
        .filter(|f| f.parent() == Some(parent))
        .cloned()
        .collect()
}

fn draw_folder(
    ui: &mut Ui,
    wb: &mut Workbench,
    p: &Palette,
    folder: &Path,
    folders: &[PathBuf],
    leaves: &[Leaf],
    depth: usize,
) {
    let filtering = !wb.filter.trim().is_empty();
    for sub in folder_children(folders, folder) {
        let has_match = !filtering || leaves.iter().any(|l| l.path.starts_with(&sub));
        if !has_match {
            continue;
        }
        let name = sub
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let open = filtering || !wb.collapsed.contains(&sub);
        let resp = ui
            .horizontal(|ui| {
                ui.add_space(depth as f32 * 14.0);
                let (rect, resp) = ui
                    .allocate_exact_size([ui.available_width(), 22.0].into(), egui::Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, p.hover);
                }
                let chevron = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 10.0, rect.center().y),
                    egui::vec2(12.0, 12.0),
                );
                let which = if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                paint_icon(ui.painter(), chevron, which, p.muted);
                ui.painter().text(
                    egui::pos2(rect.left() + 22.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &name,
                    egui::TextStyle::Body.resolve(ui.style()),
                    p.text,
                );
                resp
            })
            .inner;
        if resp.clicked() {
            if open {
                wb.collapsed.insert(sub.clone());
            } else {
                wb.collapsed.remove(&sub);
            }
        }
        let sub_for_menu = sub.clone();
        resp.context_menu(|ui| {
            if ui.button("New request here").clicked() {
                wb.dialog = Some(Dialog::NewRequest {
                    folder: sub_for_menu.clone(),
                    name: String::new(),
                    method: HttpMethod::Get,
                    url: String::new(),
                });
            }
            if ui.button("New folder here").clicked() {
                wb.dialog = Some(Dialog::NewFolder {
                    parent: sub_for_menu.clone(),
                    name: String::new(),
                });
            }
            if ui.button("Run folder").clicked() {
                wb.run_collection(Some(sub_for_menu.clone()));
            }
        });
        if open {
            draw_folder(ui, wb, p, &sub, folders, leaves, depth + 1);
        }
    }
    for leaf in leaves.iter().filter(|l| l.path.parent() == Some(folder)) {
        let selected = wb.active().is_some_and(|t| t.path == leaf.path);
        let dirty = wb.tabs.iter().any(|t| t.path == leaf.path && t.is_dirty());
        let resp = ui
            .horizontal(|ui| {
                ui.add_space(depth as f32 * 14.0 + 4.0);
                let (rect, resp) = ui
                    .allocate_exact_size([ui.available_width(), 22.0].into(), egui::Sense::click());
                if selected {
                    ui.painter().rect_filled(rect, 4.0, p.selected);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, p.hover);
                }
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2([6.0, 0.0].into()))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                child.label(
                    mono(
                        format!("{:<6}", short_method(&leaf.method)),
                        p.method(&leaf.method),
                    )
                    .small(),
                );
                let mut name = RichText::new(&leaf.name).color(p.text);
                if dirty {
                    name = name.italics();
                }
                child.add(egui::Label::new(name).truncate().selectable(false));
                resp
            })
            .inner;
        if resp.clicked() {
            wb.open_request(&leaf.path);
        }
        let path = leaf.path.clone();
        let name = leaf.name.clone();
        resp.context_menu(|ui| {
            if ui.button("Open").clicked() {
                wb.open_request(&path);
            }
            if ui.button("Rename…").clicked() {
                wb.dialog = Some(Dialog::Rename {
                    path: path.clone(),
                    name: name.clone(),
                });
            }
            if ui.button("Duplicate").clicked() {
                wb.duplicate_request(&path);
            }
            ui.separator();
            if ui.button("Delete…").clicked() {
                wb.dialog = Some(Dialog::ConfirmDelete { path: path.clone() });
            }
        });
    }
}

/// The collection sidebar.
pub fn sidebar(ui: &mut Ui, wb: &mut Workbench, p: &Palette, _req: &mut Requests) {
    sidebar_header(ui, wb, p);
    ui.separator();
    let Some(col) = wb.session.active_collection() else {
        return;
    };
    let filter = wb.filter.trim().to_lowercase();
    let leaves: Vec<Leaf> = col
        .items
        .iter()
        .filter(|i| {
            filter.is_empty()
                || i.request.meta.name.to_lowercase().contains(&filter)
                || i.request.url.to_lowercase().contains(&filter)
                || i.relative_path
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&filter)
        })
        .map(|i| Leaf {
            path: i.relative_path.clone(),
            name: i.request.meta.name.clone(),
            method: i.request.method.as_http_verb().to_string(),
        })
        .collect();
    let folders = col.folders.clone();
    egui::ScrollArea::vertical()
        .id_salt("tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            draw_folder(ui, wb, p, Path::new(""), &folders, &leaves, 0);
            if leaves.is_empty() {
                ui.add_space(12.0);
                ui.label(RichText::new("No requests").color(p.faint));
            }
        });
}
