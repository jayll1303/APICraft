//! The collection sidebar: environment picker, filter and the request tree.

use std::path::{Path, PathBuf};

use apicraft_core::HttpMethod;
use craft::egui::{self, Align, Layout, RichText, Ui};
use craft::ui::runtime::env::Env;

use super::Requests;
use crate::icons::{Icon, icon_button, paint as paint_icon};
use crate::state::{Dialog, Workbench};
use crate::theme::{Palette, corner};
use crate::widgets::{method_pill, search_field};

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
            .width(ui.available_width() - p.m.control_sm_h - ui.spacing().item_spacing.x)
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
    ui.add_space(p.m.gap_tight);
    search_field(ui, p, "tree-filter", &mut wb.filter, "Filter requests");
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
    let m = p.m;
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
                ui.add_space(depth as f32 * m.gap_section);
                let (rect, resp) = ui.allocate_exact_size(
                    [ui.available_width(), m.control_h].into(),
                    egui::Sense::click(),
                );
                if resp.hovered() {
                    ui.painter().rect_filled(rect, corner(m.radius_sm), p.hover);
                }
                let chevron = egui::Rect::from_center_size(
                    egui::pos2(
                        rect.left() + m.pad_control + m.icon_sm / 2.0,
                        rect.center().y,
                    ),
                    egui::Vec2::splat(m.icon_sm),
                );
                let which = if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                paint_icon(ui.painter(), &Env::of(ui), chevron, which, p.muted);
                ui.painter().text(
                    egui::pos2(
                        rect.left() + m.pad_control + m.icon_sm + m.gap_inline,
                        rect.center().y,
                    ),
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
                ui.add_space(depth as f32 * m.gap_section + m.gap_tight);
                let (rect, resp) = ui.allocate_exact_size(
                    [ui.available_width(), m.control_h].into(),
                    egui::Sense::click(),
                );
                if selected {
                    ui.painter()
                        .rect_filled(rect, corner(m.radius_sm), p.selected);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, corner(m.radius_sm), p.hover);
                }
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2([m.pad_control, 0.0].into()))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                child.spacing_mut().item_spacing.x = m.gap_inline;
                method_pill(&mut child, p, &leaf.method, false);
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
                ui.add_space(p.m.gap_section);
                ui.label(RichText::new("No requests").color(p.faint));
            }
        });
}
