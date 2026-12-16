//! The collection sidebar: the environment chip, the search field and the request tree, whose
//! request rows can be dragged onto a folder (or the collection root) to move the file.

use std::path::{Path, PathBuf};

use craft::behavior::IconId;
use craft::egui::{
    self, Align, Layout, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use craft::ui::primitives::{IconSpec, paint_icon as paint_catalog_icon};
use craft::ui::runtime::env::Env;
use craft::ui::style::DataColor;

use super::Requests;
use crate::icons::{Icon, icon_button, paint as paint_icon};
use crate::state::{Dialog, NoticeKind, Workbench};
use crate::theme::{Palette, corner};
use crate::widgets::{method_pill, search_field};

/// What a dragged request row carries: the request's path relative to the collection root.
struct MovePayload(PathBuf);

/// The folder a request lives in; the root is the empty path.
fn parent_of(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new(""))
}

/// Makes `resp` accept dropped request rows for `folder`: it is outlined while a request from
/// another folder hovers over it, and a release moves that request.
fn drop_target(ui: &Ui, wb: &mut Workbench, p: &Palette, resp: &Response, folder: &Path) {
    let Some(payload) = resp.dnd_hover_payload::<MovePayload>() else {
        return;
    };
    let busy = wb.runner_progress().is_some();
    let elsewhere = parent_of(&payload.0) != folder;
    if elsewhere && !busy {
        ui.painter().rect_stroke(
            resp.rect,
            corner(p.m.radius_sm),
            Stroke::new(1.5, p.accent),
            StrokeKind::Inside,
        );
    }
    let Some(payload) = resp.dnd_release_payload::<MovePayload>() else {
        return;
    };
    if busy {
        wb.say(
            NoticeKind::Info,
            "Wait for the collection run to finish before moving requests",
        );
    } else if elsewhere {
        wb.move_request(&payload.0, folder.to_path_buf());
    }
}

/// A label that follows the pointer while a request row is dragged.
fn drag_ghost(ui: &Ui, p: &Palette, method: &str, name: &str) {
    let m = p.m;
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(pos) = ui.ctx().pointer_interact_pos() else {
        return;
    };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        ui.make_persistent_id("drag-ghost"),
    ));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = painter.layout_no_wrap(format!("{method}  {name}"), font, p.text);
    let rect = Rect::from_min_size(
        pos + vec2(m.gap_item, m.gap_tight),
        galley.size() + vec2(m.pad_control * 2.0, m.gap_tight * 2.0),
    );
    painter.rect(
        rect,
        corner(m.radius_control),
        p.raised,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    painter.galley(rect.min + vec2(m.pad_control, m.gap_tight), galley, p.text);
}

/// A rounded chip that shows the active environment and opens the environment menu.
fn environment_chip(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let m = p.m;
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), m.control_h), Sense::click());
    let fill = if resp.hovered() || resp.is_pointer_button_down_on() {
        p.hover
    } else {
        p.sunken
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        corner(m.radius_control),
        fill,
        Stroke::new(1.0, p.divider),
        StrokeKind::Inside,
    );
    let env = Env::of(ui);
    let cy = rect.center().y;
    let glyph = |x: f32| Rect::from_center_size(pos2(x, cy), Vec2::splat(m.icon_sm));
    let left = rect.left() + m.pad_control;
    paint_icon(
        painter,
        &env,
        glyph(left + m.icon_sm / 2.0),
        Icon::Environments,
        p.muted,
    );
    let right = rect.right() - m.pad_control;
    paint_icon(
        painter,
        &env,
        glyph(right - m.icon_sm / 2.0),
        Icon::ChevronDown,
        p.muted,
    );
    let text_left = left + m.icon_sm + m.gap_inline;
    let text_rect = Rect::from_min_max(
        pos2(text_left, rect.top()),
        pos2(
            (right - m.icon_sm - m.gap_inline).max(text_left),
            rect.bottom(),
        ),
    );
    painter.with_clip_rect(text_rect).text(
        pos2(text_left, cy),
        egui::Align2::LEFT_CENTER,
        label,
        egui::TextStyle::Body.resolve(ui.style()),
        p.text,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Pick the environment whose variables requests use")
}

/// The collection name, its menu, the environment chip and the search field above the tree.
fn sidebar_header(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let Some(col) = wb.session.active_collection() else {
        return;
    };
    let name = col.name.clone();
    let envs: Vec<String> = col.environments.iter().map(|e| e.name.clone()).collect();
    let active = wb.session.active_environment_name().map(str::to_string);

    let header = ui.horizontal(|ui| {
        ui.set_min_height(p.m.control_h);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = icon_button(ui, Icon::More, p.text, p.hover, "Collection actions");
            egui::Popup::menu(&more).show(|ui| {
                if ui.button("New request").clicked() {
                    wb.dialog = Some(Dialog::new_request(PathBuf::new()));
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
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&name).strong().size(15.0).color(p.text))
                        .truncate()
                        .selectable(false),
                )
                .on_hover_text(&name);
            });
        });
    });
    // The header row stands for the collection root: dropping a request on it moves the
    // request out of its folder. The hover-only sense leaves clicks to the menu button.
    let root = ui.interact(
        header.response.rect,
        ui.make_persistent_id("root-drop"),
        Sense::hover(),
    );
    drop_target(ui, wb, p, &root, Path::new(""));

    ui.add_space(p.m.gap_item);
    ui.label(RichText::new("Environment").small().color(p.muted));
    let shown = active.as_deref().unwrap_or("No environment");
    let chip = environment_chip(ui, p, shown);
    egui::Popup::menu(&chip).show(|ui| {
        if ui
            .selectable_label(active.is_none(), "No environment")
            .clicked()
            && active.is_some()
        {
            wb.select_environment(None);
        }
        for e in &envs {
            let on = active.as_deref() == Some(e.as_str());
            if ui.selectable_label(on, e).clicked() && !on {
                wb.select_environment(Some(e.clone()));
            }
        }
        ui.separator();
        if ui.button("Edit environments…").clicked() {
            wb.edit_environments();
        }
    });
    ui.add_space(p.m.gap_section);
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

/// Paints the closed-folder glyph, which the shared icon set does not name.
fn paint_closed_folder(ui: &Ui, rect: Rect, color: egui::Color32) {
    let env = Env::of(ui);
    let spec = IconSpec::svg(IconId::new("folder")).data_color(DataColor::new(color));
    paint_catalog_icon(ui.painter(), &env.tokens, env.direction, rect, &spec);
}

/// A folder row: chevron, folder glyph and name. Clicking it opens or closes the folder.
fn folder_row(ui: &mut Ui, p: &Palette, name: &str, open: bool, depth: usize) -> Response {
    let m = p.m;
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * m.gap_section);
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), m.control_h), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, corner(m.radius_sm), p.hover);
        }
        let cy = rect.center().y;
        let spot = |x: f32| Rect::from_center_size(pos2(x, cy), Vec2::splat(m.icon_sm));
        let env = Env::of(ui);
        let chevron_x = rect.left() + m.gap_tight + m.icon_sm / 2.0;
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        paint_icon(ui.painter(), &env, spot(chevron_x), chevron, p.muted);
        let folder_x = chevron_x + m.icon_sm + m.gap_inline;
        if open {
            paint_icon(
                ui.painter(),
                &env,
                spot(folder_x),
                Icon::FolderOpen,
                p.muted,
            );
        } else {
            paint_closed_folder(ui, spot(folder_x), p.muted);
        }
        let text_left = folder_x + m.icon_sm / 2.0 + m.gap_inline;
        let clip = Rect::from_min_max(pos2(text_left, rect.top()), rect.max);
        ui.painter().with_clip_rect(clip).text(
            pos2(text_left, cy),
            egui::Align2::LEFT_CENTER,
            name,
            egui::TextStyle::Body.resolve(ui.style()),
            p.text,
        );
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TreeItem, true, name));
        resp
    })
    .inner
}

/// A request row: method pill, name and a dot while its tab has unsaved edits. It can be
/// clicked to open the request and dragged to move it.
fn leaf_row(
    ui: &mut Ui,
    p: &Palette,
    leaf: &Leaf,
    selected: bool,
    dirty: bool,
    depth: usize,
) -> Response {
    let m = p.m;
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * m.gap_section);
        let (rect, resp) = ui.allocate_exact_size(
            vec2(ui.available_width(), m.control_h),
            Sense::click_and_drag(),
        );
        if selected {
            ui.painter()
                .rect_filled(rect, corner(m.radius_sm), p.selected);
        } else if resp.hovered() || resp.dragged() {
            ui.painter().rect_filled(rect, corner(m.radius_sm), p.hover);
        }
        let dot = (m.icon_sm * 0.6).round();
        let dot_room = if dirty { dot + m.gap_inline } else { 0.0 };
        if dirty {
            let spot = Rect::from_center_size(
                pos2(rect.right() - m.pad_control - dot / 2.0, rect.center().y),
                Vec2::splat(dot),
            );
            paint_icon(ui.painter(), &Env::of(ui), spot, Icon::Dot, p.accent_text);
        }
        let inner = Rect::from_min_max(
            pos2(rect.left() + m.gap_tight, rect.top()),
            pos2(
                (rect.right() - m.pad_control - dot_room).max(rect.left()),
                rect.bottom(),
            ),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.spacing_mut().item_spacing.x = m.gap_inline;
        method_pill(&mut child, p, &leaf.method, false);
        child.add(
            egui::Label::new(RichText::new(&leaf.name).color(p.text))
                .truncate()
                .selectable(false),
        );
        let label = &leaf.name;
        let resp = resp.on_hover_text(leaf.path.display().to_string());
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::TreeItem, true, selected, label)
        });
        resp
    })
    .inner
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
        let resp = folder_row(ui, p, &name, open, depth);
        drop_target(ui, wb, p, &resp, &sub);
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
                wb.dialog = Some(Dialog::new_request(sub_for_menu.clone()));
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
        let resp = leaf_row(ui, p, leaf, selected, dirty, depth);
        resp.dnd_set_drag_payload(MovePayload(leaf.path.clone()));
        if resp.dragged() {
            drag_ghost(ui, p, &leaf.method, &leaf.name);
        }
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
    ui.add_space(p.m.gap_tight);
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
    let total = col.items.len();
    ui.horizontal(|ui| {
        let count = if filter.is_empty() {
            total.to_string()
        } else {
            format!("{} / {total}", leaves.len())
        };
        ui.label(RichText::new("Requests").strong().color(p.text));
        ui.label(RichText::new(count).small().color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, Icon::NewFolder, p.muted, p.hover, "New folder").clicked() {
                wb.dialog = Some(Dialog::NewFolder {
                    parent: PathBuf::new(),
                    name: String::new(),
                });
            }
            if icon_button(ui, Icon::Plus, p.muted, p.hover, "New request").clicked() {
                wb.dialog = Some(Dialog::new_request(PathBuf::new()));
            }
        });
    });
    let folders = col.folders.clone();
    let out = egui::ScrollArea::vertical()
        .id_salt("tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            draw_folder(ui, wb, p, Path::new(""), &folders, &leaves, 0);
            if leaves.is_empty() {
                ui.add_space(p.m.gap_section);
                let note = if filter.is_empty() {
                    "No requests yet"
                } else {
                    "Nothing matches the filter"
                };
                ui.label(RichText::new(note).color(p.faint));
            }
            // Where the tree ends on screen, after scrolling.
            ui.min_rect().bottom()
        });
    // The empty space under the tree is the collection root too.
    let content_bottom = out.inner.max(out.inner_rect.top());
    if content_bottom < out.inner_rect.bottom() {
        let rest = Rect::from_min_max(
            pos2(out.inner_rect.left(), content_bottom),
            out.inner_rect.max,
        );
        let resp = ui.interact(
            rest,
            ui.make_persistent_id("tree-rest-drop"),
            Sense::hover(),
        );
        drop_target(ui, wb, p, &resp, Path::new(""));
    }
}
