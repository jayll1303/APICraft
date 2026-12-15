//! Drawing the workbench: start screen, collection sidebar, request editor, response viewer and
//! dialogs. Views change the [`Workbench`] only through its methods, which dispatch engine
//! commands, and say what the app shell must do through [`Requests`].

use std::path::{Path, PathBuf};

use apicraft_core::{AuthConfig, HttpMethod, RequestBody};
use craft::egui::{self, Align, Layout, RichText, Ui};

use crate::icons::{Icon, icon, icon_button, paint as paint_icon};
use crate::state::{Dialog, NoticeKind, RequestSection, ResponseSection, Workbench};
use crate::theme::{Palette, mono};

/// A check or cross for a passed or failed check.
pub fn pass_mark(ui: &mut Ui, p: &Palette, passed: bool) {
    if passed {
        icon(ui, Icon::Check, p.good, 14.0);
    } else {
        icon(ui, Icon::Cross, p.bad, 14.0);
    }
}
use crate::widgets::{badge, code_editor, code_view, human_size, json_layout, kv_table, tab_row};

/// What a view asks the shell to do after the pass.
#[derive(Debug, Default)]
pub struct Requests {
    pub send: bool,
    pub pick_open_folder: bool,
    pub pick_new_folder: bool,
    pub copy: Option<String>,
}

/// The screen with no collection open.
pub fn start_screen(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("APICraft").size(32.0).strong().color(p.text));
        ui.label(
            RichText::new("Local-first API client for plain-text .bru collections").color(p.muted),
        );
        ui.add_space(24.0);
        ui.horizontal(|ui| {
            let w = 360.0;
            ui.add_space(((ui.available_width() - w - 140.0) / 2.0).max(0.0));
            let field = ui.add(
                egui::TextEdit::singleline(&mut wb.open_path)
                    .hint_text("Path to a collection folder")
                    .desired_width(w),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Open").clicked() || enter {
                let path = PathBuf::from(wb.open_path.trim());
                wb.open_collection(path);
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - 330.0) / 2.0).max(0.0));
            if ui.button("Open collection folder…").clicked() {
                req.pick_open_folder = true;
            }
            if ui.button("New collection…").clicked() {
                req.pick_new_folder = true;
            }
        });
        if !wb.recent.is_empty() {
            ui.add_space(28.0);
            ui.label(RichText::new("Recent").color(p.muted).small());
            let recent = wb.recent.clone();
            for path in recent {
                let label = RichText::new(path.display().to_string()).color(p.accent_text);
                if ui.add(egui::Button::new(label).frame(false)).clicked() {
                    wb.open_collection(path);
                }
            }
        }
    });
}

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

fn short_method(m: &str) -> &str {
    match m {
        "DELETE" => "DEL",
        "OPTIONS" => "OPT",
        other => other,
    }
}

/// The collection sidebar.
pub fn sidebar(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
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

/// The row of open requests.
pub fn tab_strip(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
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

/// The method, URL and Send row.
fn request_bar(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let Some(tab) = wb.active_mut() else {
        return;
    };
    let running = tab.running;
    let dirty = tab.is_dirty();
    let mut save = false;
    ui.horizontal(|ui| {
        let current = tab.draft.method;
        egui::ComboBox::from_id_salt("method")
            .selected_text(mono(current.as_http_verb(), p.method(current.as_http_verb())).strong())
            .width(92.0)
            .show_ui(ui, |ui| {
                for m in HttpMethod::ALL {
                    let verb = m.as_http_verb();
                    ui.selectable_value(&mut tab.draft.method, *m, mono(verb, p.method(verb)));
                }
            });
        let send_w = 150.0;
        ui.add(
            egui::TextEdit::singleline(&mut tab.draft.url)
                .hint_text("https://api.example.com/{{path}}")
                .font(egui::TextStyle::Monospace)
                .desired_width(ui.available_width() - send_w),
        );
        let send_label = if running { "Sending…" } else { "Send" };
        let send = egui::Button::new(RichText::new(send_label).color(p.on_accent).strong())
            .fill(p.accent)
            .min_size([72.0, 26.0].into());
        if ui
            .add_enabled(!running, send)
            .on_hover_text("Send (Ctrl+Enter)")
            .clicked()
        {
            req.send = true;
        }
        if ui
            .add_enabled(dirty, egui::Button::new("Save"))
            .on_hover_text("Save to the .bru file (Ctrl+S)")
            .clicked()
        {
            save = true;
        }
    });
    if save {
        wb.save_active();
    }
}

fn body_mode_label(mode: &str) -> &'static str {
    match mode {
        "json" => "JSON",
        "text" => "Text",
        "xml" => "XML",
        "graphql" => "GraphQL",
        "formUrlEncoded" => "Form URL-encoded",
        "multipartForm" => "Multipart form",
        _ => "No body",
    }
}

fn auth_mode_label(mode: &str) -> &'static str {
    match mode {
        "inherit" => "Inherit from folder",
        "bearer" => "Bearer token",
        "basic" => "Basic auth",
        "apikey" => "API key",
        _ => "No auth",
    }
}

fn optional_script(ui: &mut Ui, p: &Palette, title: &str, text: &mut Option<String>, hint: &str) {
    ui.label(RichText::new(title).color(p.muted).small());
    let mut s = text.clone().unwrap_or_default();
    if code_editor(ui, p, &mut s, false, 8, hint) {
        *text = if s.trim().is_empty() { None } else { Some(s) };
    }
}

/// The request editor sections.
fn request_sections(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let Some(tab) = wb.active_mut() else {
        return;
    };
    let d = &tab.draft;
    let count = |n: usize| {
        if n > 0 {
            format!(" {n}")
        } else {
            String::new()
        }
    };
    let enabled = |v: &[apicraft_core::KeyValue]| v.iter().filter(|k| k.enabled).count();
    let items: Vec<(RequestSection, String)> = RequestSection::ALL
        .iter()
        .map(|s| {
            let extra = match s {
                RequestSection::Params => count(enabled(&d.query_params) + enabled(&d.path_params)),
                RequestSection::Headers => count(enabled(&d.headers)),
                RequestSection::Assert => count(enabled(&d.assertions)),
                RequestSection::Vars => {
                    count(enabled(&d.pre_request_vars) + enabled(&d.post_response_vars))
                }
                RequestSection::Body if d.body != RequestBody::None => String::from(" •"),
                RequestSection::Auth if d.auth != AuthConfig::None => String::from(" •"),
                RequestSection::Script
                    if d.pre_request_script.is_some() || d.post_response_script.is_some() =>
                {
                    String::from(" •")
                }
                RequestSection::Tests if d.tests_script.is_some() => String::from(" •"),
                _ => String::new(),
            };
            (*s, format!("{}{extra}", s.label()))
        })
        .collect();
    tab_row(ui, p, &mut tab.section, &items);
    ui.separator();

    let draft = &mut tab.draft;
    egui::ScrollArea::vertical()
        .id_salt("req-sections")
        .auto_shrink([false, false])
        .show(ui, |ui| match tab.section {
            RequestSection::Params => {
                ui.label(RichText::new("Query").color(p.muted).small());
                kv_table(ui, p, "query", &mut draft.query_params, "name", "value");
                ui.add_space(10.0);
                ui.label(RichText::new("Path  (:name in the URL)").color(p.muted).small());
                kv_table(ui, p, "path-params", &mut draft.path_params, "name", "value");
            }
            RequestSection::Headers => {
                kv_table(ui, p, "headers", &mut draft.headers, "Header", "value");
            }
            RequestSection::Body => {
                let mode = draft.body.mode_name();
                let mut picked = mode;
                egui::ComboBox::from_id_salt("body-mode")
                    .selected_text(body_mode_label(mode))
                    .show_ui(ui, |ui| {
                        for m in RequestBody::MODE_NAMES {
                            ui.selectable_value(&mut picked, m, body_mode_label(m));
                        }
                    });
                if picked != mode {
                    let old_text = match &draft.body {
                        RequestBody::Json(s) | RequestBody::Text(s) | RequestBody::Xml(s) => {
                            Some(s.clone())
                        }
                        _ => None,
                    };
                    if let Some(mut body) = RequestBody::empty_of_mode(picked) {
                        if let (Some(t), RequestBody::Json(s) | RequestBody::Text(s) | RequestBody::Xml(s)) =
                            (old_text, &mut body)
                        {
                            *s = t;
                        }
                        draft.body = body;
                    }
                }
                ui.add_space(4.0);
                match &mut draft.body {
                    RequestBody::None => {
                        ui.label(RichText::new("This request sends no body.").color(p.faint));
                    }
                    RequestBody::Json(s) => {
                        ui.horizontal(|ui| {
                            if ui.small_button("Format").clicked()
                                && let Ok(v) = serde_json::from_str::<serde_json::Value>(s)
                                && let Ok(pretty) = serde_json::to_string_pretty(&v)
                            {
                                *s = pretty;
                            }
                        });
                        code_editor(ui, p, s, true, 14, "{ \"name\": \"{{user}}\" }");
                    }
                    RequestBody::Text(s) => {
                        code_editor(ui, p, s, false, 14, "Plain text");
                    }
                    RequestBody::Xml(s) => {
                        code_editor(ui, p, s, false, 14, "<root/>");
                    }
                    RequestBody::Graphql { query, variables } => {
                        ui.label(RichText::new("Query").color(p.muted).small());
                        code_editor(ui, p, query, false, 10, "query { viewer { id } }");
                        ui.label(RichText::new("Variables (JSON)").color(p.muted).small());
                        code_editor(ui, p, variables, true, 5, "{ }");
                    }
                    RequestBody::FormUrlEncoded(rows) => {
                        kv_table(ui, p, "form", rows, "field", "value");
                    }
                    RequestBody::MultipartForm(rows) => {
                        ui.label(
                            RichText::new("A value @file(path/in/collection) uploads that file.")
                                .color(p.faint)
                                .small(),
                        );
                        kv_table(ui, p, "multipart", rows, "field", "value or @file(…)");
                    }
                }
            }
            RequestSection::Auth => {
                let mode = draft.auth.mode_name();
                let mut picked = mode;
                egui::ComboBox::from_id_salt("auth-mode")
                    .selected_text(auth_mode_label(mode))
                    .show_ui(ui, |ui| {
                        for m in AuthConfig::MODE_NAMES {
                            ui.selectable_value(&mut picked, m, auth_mode_label(m));
                        }
                    });
                if picked != mode
                    && let Some(a) = AuthConfig::empty_of_mode(picked)
                {
                    draft.auth = a;
                }
                ui.add_space(6.0);
                let field = |ui: &mut Ui, label: &str, value: &mut String, secret: bool| {
                    let hide = secret && !value.contains("{{");
                    ui.horizontal(|ui| {
                        ui.add_sized([90.0, 20.0], egui::Label::new(label));
                        ui.add(
                            egui::TextEdit::singleline(value)
                                .password(hide)
                                .desired_width(ui.available_width()),
                        );
                    });
                };
                match &mut draft.auth {
                    AuthConfig::None => {
                        ui.label(RichText::new("No credentials are sent.").color(p.faint));
                    }
                    AuthConfig::Inherit => {
                        ui.label(
                            RichText::new("Uses the auth of the nearest folder.bru or collection.bru.")
                                .color(p.faint),
                        );
                    }
                    AuthConfig::Bearer { token } => field(ui, "Token", token, true),
                    AuthConfig::Basic { username, password } => {
                        field(ui, "Username", username, false);
                        field(ui, "Password", password, true);
                    }
                    AuthConfig::ApiKey {
                        key,
                        value,
                        placement,
                    } => {
                        field(ui, "Key", key, false);
                        field(ui, "Value", value, true);
                        ui.horizontal(|ui| {
                            ui.add_sized([90.0, 20.0], egui::Label::new("Add to"));
                            ui.selectable_value(placement, String::from("header"), "Header");
                            ui.selectable_value(placement, String::from("query"), "Query");
                        });
                    }
                }
            }
            RequestSection::Vars => {
                ui.label(RichText::new("Before the request").color(p.muted).small());
                kv_table(ui, p, "pre-vars", &mut draft.pre_request_vars, "name", "value or {{var}}");
                ui.add_space(10.0);
                ui.label(RichText::new("After the response").color(p.muted).small());
                kv_table(
                    ui,
                    p,
                    "post-vars",
                    &mut draft.post_response_vars,
                    "name",
                    "res.body.token",
                );
            }
            RequestSection::Script => {
                optional_script(
                    ui,
                    p,
                    "Before the request (Rhai)",
                    &mut draft.pre_request_script,
                    "req.set_header(\"X-Time\", \"…\");  vars.set(\"id\", 42);",
                );
                ui.add_space(8.0);
                optional_script(
                    ui,
                    p,
                    "After the response (Rhai)",
                    &mut draft.post_response_script,
                    "vars.set(\"token\", res.body.token);",
                );
            }
            RequestSection::Assert => {
                ui.label(
                    RichText::new("res.status: eq 200 · res.body.items: length 3 · res.headers.content-type: contains json")
                        .color(p.faint)
                        .small(),
                );
                kv_table(ui, p, "asserts", &mut draft.assertions, "res.status", "eq 200");
            }
            RequestSection::Tests => {
                optional_script(
                    ui,
                    p,
                    "Tests (Rhai)",
                    &mut draft.tests_script,
                    "test(\"ok\", || expect(res.status == 200));",
                );
            }
            RequestSection::Docs => {
                let mut s = draft.docs.clone().unwrap_or_default();
                if code_editor(ui, p, &mut s, false, 12, "Notes about this request (Markdown)") {
                    draft.docs = if s.trim().is_empty() { None } else { Some(s) };
                }
            }
        });
}

/// The response viewer.
fn response_panel(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let Some(tab) = wb.active_mut() else {
        return;
    };
    if tab.running {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.spinner();
            ui.label(RichText::new("Waiting for the response…").color(p.muted));
        });
        return;
    }
    let Some(report) = tab.report.clone() else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Send the request to see its response").color(p.faint));
            ui.label(RichText::new("Ctrl+Enter").color(p.faint).small());
        });
        return;
    };

    ui.horizontal(|ui| {
        if let Some(r) = &report.response {
            let c = p.status(r.status);
            badge(ui, &format!("{} {}", r.status, r.reason), c, p.sunken);
            ui.label(RichText::new(format!("{} ms", r.duration_ms)).color(p.muted));
            ui.label(RichText::new(human_size(r.body_bytes)).color(p.muted));
        } else {
            badge(ui, "No response", p.bad, p.bad_bg);
        }
        let (ok, bad) = report.check_counts();
        if ok + bad > 0 {
            let color = if bad == 0 { p.good } else { p.bad };
            ui.label(RichText::new(format!("checks {ok}/{}", ok + bad)).color(color));
        }
    });
    if let Some(e) = &report.error {
        ui.label(RichText::new(e).color(p.bad));
    }
    for e in &report.script_errors {
        ui.label(RichText::new(e).color(p.bad).small());
    }
    if !report.unresolved.is_empty() {
        ui.label(
            RichText::new(format!(
                "Unresolved: {}",
                report
                    .unresolved
                    .iter()
                    .map(|v| format!("{{{{{v}}}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .color(p.warn)
            .small(),
        );
    }
    let header_count = report.response.as_ref().map_or(0, |r| r.headers.len());
    let checks = report.assertions.len() + report.tests.len();
    let items: Vec<(ResponseSection, String)> = ResponseSection::ALL
        .iter()
        .map(|s| {
            let label = match s {
                ResponseSection::Headers if header_count > 0 => format!("Headers {header_count}"),
                ResponseSection::Checks if checks > 0 => format!("Checks {checks}"),
                _ => s.label().to_string(),
            };
            (*s, label)
        })
        .collect();
    tab_row(ui, p, &mut tab.response_section, &items);
    ui.separator();

    egui::ScrollArea::both()
        .id_salt("resp")
        .auto_shrink([false, false])
        .show(ui, |ui| match tab.response_section {
            ResponseSection::Body => {
                if let Some(r) = &report.response {
                    ui.horizontal(|ui| {
                        if ui.small_button("Copy").clicked() {
                            req.copy = Some(r.body.clone());
                        }
                    });
                    let is_json = r.json().is_some();
                    let shown = if is_json {
                        r.pretty_body()
                    } else {
                        r.body.clone()
                    };
                    code_view(ui, p, &shown, is_json);
                }
            }
            ResponseSection::Headers => {
                if let Some(r) = &report.response {
                    egui::Grid::new("resp-headers")
                        .num_columns(2)
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, v) in &r.headers {
                                ui.label(mono(k, p.accent_text));
                                ui.add(egui::Label::new(mono(v, p.text)).wrap());
                                ui.end_row();
                            }
                        });
                }
            }
            ResponseSection::Checks => {
                if checks == 0 {
                    ui.label(
                        RichText::new("No assertions or tests. Add them under Assert and Tests.")
                            .color(p.faint),
                    );
                }
                for a in &report.assertions {
                    ui.horizontal(|ui| {
                        pass_mark(ui, p, a.passed);
                        ui.label(mono(format!("{}: {}", a.expression, a.expected), p.text));
                        ui.label(RichText::new(&a.detail).color(p.muted).small());
                    });
                }
                for t in &report.tests {
                    ui.horizontal(|ui| {
                        pass_mark(ui, p, t.passed);
                        ui.label(RichText::new(&t.name).color(p.text));
                        if let Some(e) = &t.error {
                            ui.label(RichText::new(e).color(p.bad).small());
                        }
                    });
                }
                if !report.logs.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Script log").color(p.muted).small());
                    for l in &report.logs {
                        ui.label(mono(l, p.text));
                    }
                }
            }
            ResponseSection::Timeline => {
                if let Some(sent) = &report.sent {
                    ui.label(mono(format!("{} {}", sent.method, sent.url), p.text).strong());
                    for (k, v) in &sent.headers {
                        ui.label(mono(format!("{k}: {v}"), p.muted));
                    }
                    if !sent.body.is_empty() {
                        ui.add_space(4.0);
                        let font = egui::TextStyle::Monospace.resolve(ui.style());
                        let job = json_layout(&sent.body, p, font, ui.available_width());
                        ui.label(job);
                    }
                }
                if let Some(r) = &report.response {
                    ui.add_space(8.0);
                    ui.label(
                        mono(
                            format!("{} {} {}", r.http_version, r.status, r.reason),
                            p.status(r.status),
                        )
                        .strong(),
                    );
                    if r.final_url
                        != report
                            .sent
                            .as_ref()
                            .map(|s| s.url.clone())
                            .unwrap_or_default()
                    {
                        ui.label(mono(format!("from {}", r.final_url), p.muted));
                    }
                }
                if let Some(curl) = &report.curl {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("curl").color(p.muted).small());
                        if ui.small_button("Copy").clicked() {
                            req.copy = Some(curl.clone());
                        }
                    });
                    code_view(ui, p, curl, false);
                }
            }
        });
}

/// The body when a collection is open.
pub fn workbench(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(270.0)
        .size_range(180.0..=520.0)
        .frame(egui::Frame::new().fill(p.chrome).inner_margin(8))
        .show(ui, |ui| sidebar(ui, wb, p));

    if wb.tabs.is_empty() {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.panel))
            .show(ui, |ui| {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Pick a request on the left, or").color(p.muted));
                    if ui.button("New request").clicked() {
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

    egui::Panel::top("tabs")
        .frame(
            egui::Frame::new()
                .fill(p.chrome)
                .inner_margin(egui::Margin {
                    left: 6,
                    right: 6,
                    top: 6,
                    bottom: 0,
                }),
        )
        .show(ui, |ui| tab_strip(ui, wb, p));
    egui::Panel::top("request-bar")
        .frame(egui::Frame::new().fill(p.panel).inner_margin(8))
        .show(ui, |ui| request_bar(ui, wb, p, req));
    let avail = ui.available_width();
    let mut response = egui::Panel::right("response")
        .resizable(true)
        .size_range(260.0..=f32::INFINITY);
    // The first frames can be laid out narrower than the window; size the pane once the real
    // width is known, then leave it to the user.
    if !wb.response_sized && avail > 700.0 {
        response = response.exact_size((avail * 0.46).round());
        wb.response_sized = true;
    }
    response
        .frame(egui::Frame::new().fill(p.panel).inner_margin(8))
        .show(ui, |ui| response_panel(ui, wb, p, req));
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.panel).inner_margin(8))
        .show(ui, |ui| request_sections(ui, wb, p));
}

/// The status bar text.
pub fn status_bar(ui: &mut Ui, wb: &Workbench, p: &Palette) {
    ui.horizontal(|ui| {
        if let Some(n) = &wb.notice {
            let c = match n.kind {
                NoticeKind::Info => p.muted,
                NoticeKind::Good => p.good,
                NoticeKind::Bad => p.bad,
            };
            ui.label(RichText::new(&n.text).color(c).small());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if wb.has_collection() {
                let vars = wb.session.runtime_vars().len();
                ui.label(
                    RichText::new(format!(
                        "env: {} · runtime vars: {vars}",
                        wb.session.active_environment_name().unwrap_or("none")
                    ))
                    .color(p.muted)
                    .small(),
                );
            }
        });
    });
}
