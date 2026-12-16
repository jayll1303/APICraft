//! The workbench's dialogs, drawn as egui windows over the body.

use std::path::{Path, PathBuf};

use apicraft_core::HttpMethod;
use apicraft_engine::{EngineCommand, MASK};
use craft::egui::{self, RichText, Ui};

use crate::state::{Dialog, NoticeKind, Workbench};
use crate::theme::{Palette, mono};

/// What a dialog decided this frame.
enum Outcome {
    Keep,
    Close,
}

fn window<'a>(title: &'a str) -> egui::Window<'a> {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 90.0])
}

fn enter(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn escape(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Escape))
}

fn folder_label(folder: &Path) -> String {
    if folder.as_os_str().is_empty() {
        String::from("collection root")
    } else {
        folder.display().to_string()
    }
}

/// Draws the open dialog, if any.
pub fn show(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let Some(mut dialog) = wb.dialog.take() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let outcome = match &mut dialog {
        Dialog::NewRequest {
            folder,
            name,
            method,
            url,
        } => {
            let mut out = Outcome::Keep;
            window("New request").show(&ctx, |ui| {
                ui.label(RichText::new(format!("In {}", folder_label(folder))).color(p.muted));
                egui::Grid::new("new-req").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(320.0));
                    r.request_focus();
                    ui.end_row();
                    ui.label("Method");
                    egui::ComboBox::from_id_salt("new-req-method")
                        .selected_text(method.as_http_verb())
                        .show_ui(ui, |ui| {
                            for m in HttpMethod::ALL {
                                ui.selectable_value(method, *m, m.as_http_verb());
                            }
                        });
                    ui.end_row();
                    ui.label("URL");
                    ui.add(
                        egui::TextEdit::singleline(url)
                            .hint_text("{{baseUrl}}/items")
                            .desired_width(320.0),
                    );
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    let ok = !name.trim().is_empty();
                    if (ui.add_enabled(ok, egui::Button::new("Create")).clicked()
                        || (ok && enter(ui)))
                        && !escape(ui)
                    {
                        wb.create_request(
                            folder.clone(),
                            name.trim().to_string(),
                            *method,
                            url.clone(),
                        );
                        out = Outcome::Close;
                    }
                    if ui.button("Cancel").clicked() || escape(ui) {
                        out = Outcome::Close;
                    }
                });
            });
            out
        }
        Dialog::NewFolder { parent, name } => {
            let mut out = Outcome::Keep;
            window("New folder").show(&ctx, |ui| {
                ui.label(RichText::new(format!("In {}", folder_label(parent))).color(p.muted));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(300.0));
                r.request_focus();
                ui.horizontal(|ui| {
                    let ok = !name.trim().is_empty();
                    if ui.add_enabled(ok, egui::Button::new("Create")).clicked()
                        || (ok && enter(ui))
                    {
                        wb.create_folder(parent.join(name.trim()));
                        out = Outcome::Close;
                    }
                    if ui.button("Cancel").clicked() || escape(ui) {
                        out = Outcome::Close;
                    }
                });
            });
            out
        }
        Dialog::Rename { path, name } => {
            let mut out = Outcome::Keep;
            window("Rename request").show(&ctx, |ui| {
                ui.label(RichText::new(path.display().to_string()).color(p.muted));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(300.0));
                r.request_focus();
                ui.horizontal(|ui| {
                    let ok = !name.trim().is_empty();
                    if ui.add_enabled(ok, egui::Button::new("Rename")).clicked()
                        || (ok && enter(ui))
                    {
                        wb.rename_request(path, name.trim().to_string());
                        out = Outcome::Close;
                    }
                    if ui.button("Cancel").clicked() || escape(ui) {
                        out = Outcome::Close;
                    }
                });
            });
            out
        }
        Dialog::ConfirmDelete { path } => {
            let mut out = Outcome::Keep;
            window("Delete request").show(&ctx, |ui| {
                ui.label(format!("Delete {} from disk?", path.display()));
                ui.label(
                    RichText::new("This removes the .bru file.")
                        .color(p.muted)
                        .small(),
                );
                ui.horizontal(|ui| {
                    let del =
                        egui::Button::new(RichText::new("Delete").color(p.on_accent)).fill(p.bad);
                    if ui.add(del).clicked() {
                        wb.delete_request(path);
                        out = Outcome::Close;
                    }
                    if ui.button("Cancel").clicked() || escape(ui) {
                        out = Outcome::Close;
                    }
                });
            });
            out
        }
        Dialog::Environments {
            selected,
            new_env,
            new_key,
            new_value,
            new_secret,
        } => environments(
            &ctx, wb, p, selected, new_env, new_key, new_value, new_secret,
        ),
        Dialog::Runner => {
            let mut open = true;
            egui::Window::new("Collection run")
                .open(&mut open)
                .default_size([560.0, 380.0])
                .show(&ctx, |ui| runner(ui, wb, p));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::History => {
            let mut open = true;
            egui::Window::new("History")
                .open(&mut open)
                .default_size([620.0, 400.0])
                .show(&ctx, |ui| history(ui, wb, p));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::About => {
            let mut open = true;
            egui::Window::new("About APICraft")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(&ctx, |ui| {
                    ui.label(RichText::new("APICraft").strong().size(18.0));
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.label("A local-first API client for .bru collections.");
                    ui.label("Pure Rust · runs from the GUI, the CLI and MCP.");
                    ui.label(RichText::new("MIT OR Apache-2.0").color(p.muted).small());
                });
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
    };
    // A dialog may have opened another one (a run opens the runner): keep the newer.
    if matches!(outcome, Outcome::Keep) && wb.dialog.is_none() {
        wb.dialog = Some(dialog);
    }
}

#[allow(clippy::too_many_arguments)]
fn environments(
    ctx: &egui::Context,
    wb: &mut Workbench,
    p: &Palette,
    selected: &mut Option<String>,
    new_env: &mut String,
    new_key: &mut String,
    new_value: &mut String,
    new_secret: &mut bool,
) -> Outcome {
    let mut open = true;
    let mut esc = false;
    let names: Vec<String> = wb
        .session
        .active_collection()
        .map(|c| c.environments.iter().map(|e| e.name.clone()).collect())
        .unwrap_or_default();
    if selected.as_ref().is_none_or(|s| !names.contains(s)) {
        *selected = names.first().cloned();
    }
    egui::Window::new("Environments")
        .open(&mut open)
        .default_size([620.0, 400.0])
        .show(ctx, |ui| {
            esc = escape(ui);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(160.0);
                    for n in &names {
                        let on = selected.as_deref() == Some(n.as_str());
                        if ui.selectable_label(on, n).clicked() {
                            *selected = Some(n.clone());
                        }
                    }
                    ui.separator();
                    ui.add(
                        egui::TextEdit::singleline(new_env)
                            .hint_text("new environment")
                            .desired_width(150.0),
                    );
                    if ui
                        .add_enabled(!new_env.trim().is_empty(), egui::Button::new("Add"))
                        .clicked()
                    {
                        let name = new_env.trim().to_string();
                        if wb
                            .exec(EngineCommand::CreateEnvironment { name: name.clone() })
                            .is_some()
                        {
                            *selected = Some(name);
                            new_env.clear();
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    let Some(env) = selected.clone() else {
                        ui.label(RichText::new("No environments yet").color(p.faint));
                        return;
                    };
                    let active = wb.session.active_environment_name() == Some(env.as_str());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&env).strong());
                        if active {
                            ui.label(RichText::new("active").color(p.good).small());
                        } else if ui.small_button("Use").clicked() {
                            wb.select_environment(Some(env.clone()));
                        }
                    });
                    let mut remove: Option<String> = None;
                    if let Some(view) = wb.environment_view(&env) {
                        egui::Grid::new("env-vars")
                            .num_columns(3)
                            .striped(true)
                            .show(ui, |ui| {
                                for v in &view.vars {
                                    ui.label(mono(&v.key, p.accent_text));
                                    let shown = if v.secret { MASK } else { v.value.as_str() };
                                    ui.label(mono(shown, if v.enabled { p.text } else { p.faint }))
                                        .on_hover_text(if v.secret {
                                            "Secret: kept outside the collection"
                                        } else {
                                            ""
                                        });
                                    if crate::icons::icon_button(
                                        ui,
                                        crate::icons::Icon::Close,
                                        p.muted,
                                        p.hover,
                                        "Remove",
                                    )
                                    .clicked()
                                    {
                                        remove = Some(v.key.clone());
                                    }
                                    ui.end_row();
                                }
                            });
                    }
                    if let Some(key) = remove {
                        wb.exec(EngineCommand::RemoveEnvVar {
                            env: Some(env.clone()),
                            key,
                        });
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(new_key).hint_text("name").desired_width(120.0));
                        ui.add(
                            egui::TextEdit::singleline(new_value)
                                .hint_text("value")
                                .password(*new_secret)
                                .desired_width(160.0),
                        );
                        ui.checkbox(new_secret, "secret");
                        if ui
                            .add_enabled(!new_key.trim().is_empty(), egui::Button::new("Set"))
                            .clicked()
                            && wb
                                .exec(EngineCommand::SetEnvVar {
                                    env: Some(env.clone()),
                                    key: new_key.trim().to_string(),
                                    value: new_value.clone(),
                                    secret: *new_secret,
                                })
                                .is_some()
                        {
                            new_key.clear();
                            new_value.clear();
                            *new_secret = false;
                        }
                    });
                    ui.label(
                        RichText::new("Secret values are stored in your user config folder, never in the .bru file.")
                            .color(p.faint)
                            .small(),
                    );
                });
            });
        });
    if open && !esc {
        Outcome::Keep
    } else {
        Outcome::Close
    }
}

fn runner(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let Some(report) = wb.runner.clone() else {
        ui.label("No run yet");
        return;
    };
    if let Some((done, total)) = wb.runner_progress() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("{done} of {total}"));
        });
        ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32));
    }
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{} passed", report.passed))
                .color(p.good)
                .strong(),
        );
        ui.label(
            RichText::new(format!("{} failed", report.failed)).color(if report.failed > 0 {
                p.bad
            } else {
                p.muted
            }),
        );
        ui.label(RichText::new(format!("{} ms", report.duration_ms)).color(p.muted));
        if report.stopped_early {
            ui.label(RichText::new("stopped early").color(p.warn));
        }
    });
    ui.separator();
    let mut open: Option<PathBuf> = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("runner")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for e in &report.entries {
                    crate::widgets::pass_mark(ui, p, e.passed);
                    if ui.link(&e.name).clicked() {
                        open = Some(e.path.clone());
                    }
                    ui.label(e.status.map_or_else(
                        || RichText::new("—"),
                        |s| RichText::new(s.to_string()).color(p.status(s)),
                    ));
                    let detail = e.error.clone().unwrap_or_else(|| {
                        format!(
                            "{} ms · checks {}/{}",
                            e.duration_ms.unwrap_or(0),
                            e.passed_checks,
                            e.passed_checks + e.failed_checks
                        )
                    });
                    ui.label(RichText::new(detail).color(p.muted).small());
                    ui.end_row();
                }
            });
    });
    if let Some(path) = open {
        wb.open_request(&path);
    }
}

fn history(ui: &mut Ui, wb: &mut Workbench, p: &Palette) {
    let entries: Vec<_> = wb.session.history().iter().rev().cloned().collect();
    if entries.is_empty() {
        ui.label(RichText::new("Nothing sent yet").color(p.faint));
        return;
    }
    let mut open: Option<PathBuf> = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("history")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for e in &entries {
                    ui.label(mono(&e.method, p.method(&e.method)));
                    let name = if let Some(path) = &e.path {
                        if ui.link(&e.name).clicked() {
                            open = Some(path.clone());
                        }
                        String::new()
                    } else {
                        e.name.clone()
                    };
                    if !name.is_empty() {
                        ui.label(name);
                    }
                    ui.label(e.status.map_or_else(
                        || RichText::new("error").color(p.bad),
                        |s| RichText::new(s.to_string()).color(p.status(s)),
                    ));
                    ui.label(mono(&e.url, p.muted));
                    ui.end_row();
                }
            });
    });
    if let Some(path) = open {
        wb.open_request(&path);
        wb.say(NoticeKind::Info, format!("Opened {}", path.display()));
    }
}
