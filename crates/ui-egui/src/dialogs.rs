//! The workbench's dialogs, drawn as egui windows over the body.

use std::path::{Path, PathBuf};

use apicraft_core::HttpMethod;
use apicraft_engine::{EngineCommand, MASK, RequestOutcome};
use craft::egui::{self, RichText, Ui};

use crate::state::{Dialog, NoticeKind, Workbench};
use crate::theme::{Palette, mono};
use crate::widgets::{primary_button, secondary_button};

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

/// A movable, resizable dialog that opens centred below the title bar, like [`window`].
fn panel<'a>(ctx: &egui::Context, title: &'a str, size: [f32; 2]) -> egui::Window<'a> {
    egui::Window::new(title)
        .collapsible(false)
        .default_size(size)
        .pivot(egui::Align2::CENTER_TOP)
        .default_pos(ctx.content_rect().center_top() + egui::vec2(0.0, 90.0))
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
            limit,
        } => environments(
            &ctx, wb, p, selected, new_env, new_key, new_value, new_secret, limit,
        ),
        Dialog::Runner => {
            let mut open = true;
            panel(&ctx, "Collection run", [560.0, 380.0])
                .open(&mut open)
                .show(&ctx, |ui| runner(ui, wb, p));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::History => {
            let mut open = true;
            panel(&ctx, "History", [620.0, 400.0])
                .open(&mut open)
                .show(&ctx, |ui| history(ui, wb, p));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::Cookies {
            reveal,
            enabled,
            cookies: list,
        } => {
            let mut open = true;
            panel(&ctx, "Cookies", [660.0, 380.0])
                .open(&mut open)
                .show(&ctx, |ui| cookies(ui, wb, p, *reveal, *enabled, list));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                // An action in this frame may have read the cookies again: close that copy too.
                wb.dialog = None;
                Outcome::Close
            }
        }
        Dialog::Diff(report) => {
            let mut open = true;
            panel(&ctx, "Compared with snapshot", [600.0, 360.0])
                .open(&mut open)
                .show(&ctx, |ui| diff(ui, report, p));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::Imported(report) => {
            let mut open = true;
            let mut environments = false;
            panel(&ctx, "Import report", [660.0, 460.0])
                .open(&mut open)
                .show(&ctx, |ui| environments = imported(ui, report, p));
            if environments {
                wb.edit_environments();
                Outcome::Close
            } else if open && !escape(ui) {
                Outcome::Keep
            } else {
                Outcome::Close
            }
        }
        Dialog::Agent { reason } => {
            let mut open = true;
            panel(&ctx, "Agent", [660.0, 460.0])
                .open(&mut open)
                .show(&ctx, |ui| agent(ui, wb, p, reason));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
                wb.agents.comparison = None;
                Outcome::Close
            }
        }
        Dialog::About => {
            let mut open = true;
            panel(&ctx, "About APICraft", [320.0, 160.0])
                .open(&mut open)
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
    limit: &mut Option<(String, String)>,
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
    panel(ctx, "Environments", [620.0, 400.0])
        .open(&mut open)
        .show(ctx, |ui| {
            esc = escape(ui);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(160.0);
                    for n in &names {
                        let on = selected.as_deref() == Some(n.as_str());
                        if ui.selectable_label(on, n).clicked() {
                            *selected = Some(n.clone());
                            *limit = None;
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
                            .num_columns(4)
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
                                    if v.secret {
                                        let hosts = if v.hosts.is_empty() {
                                            String::from("any host")
                                        } else {
                                            v.hosts.join(", ")
                                        };
                                        if ui
                                            .small_button(hosts)
                                            .on_hover_text("The hosts this secret may be sent to")
                                            .clicked()
                                        {
                                            *limit = Some((v.key.clone(), v.hosts.join(", ")));
                                        }
                                    } else {
                                        ui.label("");
                                    }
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
                    host_limit(ui, wb, p, &env, limit);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(new_key)
                                .hint_text("name")
                                .desired_width(120.0),
                        );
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
                            && wb.set_env_var(&env, new_key.trim(), new_value, *new_secret)
                        {
                            new_key.clear();
                            new_value.clear();
                            *new_secret = false;
                        }
                    });
                    ui.label(
                        RichText::new("Secret values never go into the .bru file.")
                            .color(p.faint)
                            .small(),
                    );
                    let secrets = wb.session.secret_status();
                    ui.label(
                        RichText::new(secrets.message)
                            .color(if secrets.warning { p.warn } else { p.faint })
                            .small(),
                    );
                    if secrets.store == "lost" && ui.button("Start again").clicked() {
                        wb.exec(EngineCommand::ResetSecrets);
                    }
                });
            });
        });
    if open && !esc {
        Outcome::Keep
    } else {
        Outcome::Close
    }
}

/// Edits the hosts one secret of environment `env` may be sent to.
fn host_limit(
    ui: &mut Ui,
    wb: &mut Workbench,
    p: &Palette,
    env: &str,
    limit: &mut Option<(String, String)>,
) {
    let Some((key, hosts)) = limit else {
        return;
    };
    let mut close = false;
    ui.add_space(6.0);
    ui.label(format!("Send {key} only to"));
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(hosts)
                .hint_text("any host")
                .desired_width(240.0),
        );
        if ui.button("Save hosts").clicked() {
            close = wb
                .exec(EngineCommand::LimitSecret {
                    env: Some(env.to_string()),
                    key: key.clone(),
                    hosts: vec![hosts.clone()],
                })
                .is_some();
        }
        if ui.button("Cancel").clicked() {
            close = true;
        }
    });
    ui.label(
        RichText::new(
            "Separate hosts with commas. *.example.com also covers its subdomains. Leave empty \
             for any host.",
        )
        .color(p.faint)
        .small(),
    );
    if close {
        *limit = None;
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

/// The cookies kept for the active environment: view, remove, clear, and the on/off switch.
fn cookies(
    ui: &mut Ui,
    wb: &mut Workbench,
    p: &Palette,
    reveal: bool,
    enabled: bool,
    list: &[apicraft_engine::CookieView],
) {
    let mut command: Option<EngineCommand> = None;
    let mut show = reveal;
    ui.horizontal(|ui| {
        let mut on = enabled;
        if ui
            .checkbox(&mut on, "Send and store cookies")
            .on_hover_text("For this collection, in the app, the CLI and for agents")
            .changed()
        {
            command = Some(EngineCommand::EnableCookies { enabled: on });
        }
        ui.checkbox(&mut show, "Show values");
        if ui
            .add_enabled(!list.is_empty(), egui::Button::new("Clear all"))
            .clicked()
        {
            command = Some(EngineCommand::ClearCookies {
                domain: None,
                name: None,
            });
        }
    });
    let env = wb.session.active_environment_name().map_or_else(
        || String::from("no environment"),
        |e| format!("environment {e}"),
    );
    ui.label(
        RichText::new(format!(
            "Cookies for {env}, stored in your user config folder, never in the collection."
        ))
        .color(p.muted)
        .small(),
    );
    ui.separator();
    if list.is_empty() {
        ui.label(RichText::new("No cookies stored").color(p.faint));
    } else {
        egui::ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("cookies")
                .num_columns(5)
                .striped(true)
                .show(ui, |ui| {
                    for c in list {
                        ui.label(mono(&c.name, p.accent_text));
                        let mut value: String = c.value.chars().take(60).collect();
                        if value.len() < c.value.len() {
                            value.push('…');
                        }
                        ui.label(mono(&value, p.text));
                        let scope = if c.host_only { "" } else { "*." };
                        ui.label(mono(format!("{scope}{}{}", c.domain, c.path), p.muted));
                        ui.label(RichText::new(cookie_notes(c)).color(p.muted).small());
                        if crate::icons::icon_button(
                            ui,
                            crate::icons::Icon::Close,
                            p.muted,
                            p.hover,
                            "Remove cookies with this name and domain",
                        )
                        .clicked()
                        {
                            command = Some(EngineCommand::ClearCookies {
                                domain: Some(c.domain.clone()),
                                name: Some(c.name.clone()),
                            });
                        }
                        ui.end_row();
                    }
                });
        });
    }
    let changed = command.is_some_and(|c| wb.exec(c).is_some());
    if changed || show != reveal {
        wb.show_cookies(show);
    }
}

/// When a cookie ends, and its flags.
fn cookie_notes(c: &apicraft_engine::CookieView) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut out = match c.expires.map(|t| t.saturating_sub(now)) {
        None => String::from("session"),
        Some(d @ 0..60) => format!("{d} s left"),
        Some(d @ 60..3600) => format!("{} min left", d / 60),
        Some(d @ 3600..86_400) => format!("{} h left", d / 3600),
        Some(d) => format!("{} d left", d / 86_400),
    };
    if c.secure {
        out.push_str(" · Secure");
    }
    if c.http_only {
        out.push_str(" · HttpOnly");
    }
    out
}

fn diff(ui: &mut Ui, report: &apicraft_engine::DiffReport, p: &Palette) {
    if report.missing_snapshot {
        ui.label(
            RichText::new("This request has no snapshot yet. Use Save response as snapshot.")
                .color(p.muted),
        );
        return;
    }
    if report.matches {
        ui.label(RichText::new("✓ The response matches its snapshot.").color(p.good));
        return;
    }
    ui.label(
        RichText::new(format!("{} differences", report.changes.len()))
            .strong()
            .color(p.warn),
    );
    changes(ui, &report.changes, p);
}

fn changes(ui: &mut Ui, changes: &[apicraft_engine::Change], p: &Palette) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("diff")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for c in changes {
                    let tone = match c.kind {
                        "added" => p.good,
                        "removed" => p.bad,
                        _ => p.warn,
                    };
                    ui.label(RichText::new(c.kind.replace('_', " ")).color(tone).small());
                    ui.label(mono(&c.path, p.text));
                    ui.label(mono(c.before.as_deref().unwrap_or("—"), p.muted));
                    ui.label(mono(c.after.as_deref().unwrap_or("—"), p.text));
                    ui.end_row();
                }
            });
    });
}

/// What an import brought in, what is still to do, and what was left out. Returns whether to go
/// on to the environments.
fn imported(ui: &mut Ui, report: &apicraft_engine::ImportReport, p: &Palette) -> bool {
    let mut environments = false;
    let s = report.summary;
    ui.label(RichText::new(&report.title).strong());
    egui::Grid::new("import-summary")
        .num_columns(2)
        .show(ui, |ui| {
            for (count, what, tone) in [
                (s.imported, "requests imported", p.text),
                (s.ready, "can run as they are", p.good),
                (s.missing_variables, "miss variables", p.warn),
                (
                    s.unsupported_scripts,
                    "have scripts that do not run",
                    p.warn,
                ),
                (
                    report.skipped.len(),
                    "files already existed and were kept",
                    p.muted,
                ),
            ] {
                let tone = if count == 0 { p.faint } else { tone };
                ui.label(RichText::new(count.to_string()).strong().color(tone));
                ui.label(what);
                ui.end_row();
            }
        });
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("Checked with environment {}.", report.environment))
                .color(p.muted),
        );
        if !report.needs_values.is_empty() {
            ui.label(format!(
                "Set values for: {}",
                report.needs_values.join(", ")
            ));
            environments = secondary_button(ui, p, None, "Edit environments").clicked();
        }
    });
    if !report.kept_variables.is_empty() {
        ui.label(
            RichText::new(format!(
                "Kept the values you already had for: {}",
                report.kept_variables.join(", ")
            ))
            .color(p.muted),
        );
    }
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        let open: Vec<_> = report.requests.iter().filter(|r| !r.ready).collect();
        if !open.is_empty() {
            ui.label(RichText::new("Requests that need attention").strong());
            egui::Grid::new("import-requests")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for r in open {
                        ui.label(mono(r.path.display().to_string(), p.text));
                        ui.label(RichText::new(r.attention()).small().color(p.muted));
                        ui.end_row();
                    }
                });
        }
        if !report.unsupported.is_empty() {
            ui.add_space(p.m.gap_item);
            ui.label(RichText::new("Not converted").strong());
            egui::Grid::new("import-unsupported")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    for u in &report.unsupported {
                        ui.label(RichText::new(u.kind).small().color(p.warn));
                        ui.label(&u.location);
                        ui.label(RichText::new(&u.detail).small().color(p.muted));
                        ui.end_row();
                    }
                });
        }
    });
    environments
}

/// `secs` (Unix time) as "12 s ago", "3 min ago", "2 h ago" or "4 d ago".
fn ago(secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let d = now.saturating_sub(secs);
    match d {
        0..60 => format!("{d} s ago"),
        60..3600 => format!("{} min ago", d / 60),
        3600..86_400 => format!("{} h ago", d / 3600),
        _ => format!("{} d ago", d / 86_400),
    }
}

/// One line about a policy's rules.
fn policy_lines(policy: &apicraft_engine::EnvPolicy) -> Vec<String> {
    let mut out = Vec::new();
    if !policy.allow_hosts.is_empty() {
        out.push(format!("Hosts: {}", policy.allow_hosts.join(", ")));
    }
    if !policy.deny_methods.is_empty() {
        out.push(format!("Never: {}", policy.deny_methods.join(", ")));
    }
    if policy.require_approval {
        out.push(String::from("Every request needs your approval"));
    } else if !policy.approve_methods.is_empty() {
        out.push(format!(
            "Needs your approval: {}",
            policy.approve_methods.join(", ")
        ));
    }
    if let Some(n) = policy.max_requests_per_minute {
        out.push(format!("At most {n} requests per minute"));
    }
    out
}

/// How an agent that gave no name is shown.
const UNNAMED_AGENT: &str = "Unnamed agent";

/// One command of an agent, and the requests it sent. `compare` is set to the request whose
/// Compare button was clicked.
fn activity(
    ui: &mut Ui,
    entry: &apicraft_engine::ActivityEntry,
    p: &Palette,
    compare: &mut Option<String>,
) {
    ui.horizontal_wrapped(|ui| {
        let (mark, tone) = if entry.ok {
            ("✓", p.good)
        } else {
            ("✗", p.bad)
        };
        ui.label(RichText::new(mark).color(tone));
        ui.label(mono(&entry.command, p.text))
            .on_hover_text(&entry.args);
        let mut about = format!(
            "{} · {}",
            entry.agent.as_deref().unwrap_or(UNNAMED_AGENT),
            ago(entry.at)
        );
        if let Some(env) = &entry.environment {
            about.push_str(&format!(" · {env}"));
        }
        ui.label(RichText::new(about).small().color(p.muted));
        if entry.requests.is_empty() {
            ui.label(RichText::new(&entry.detail).small().color(p.muted));
        }
    });
    for r in &entry.requests {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(p.m.pad_control * 2.0);
            ui.label(mono(&r.method, p.method(&r.method)));
            ui.label(mono(&r.url, p.text));
            let tone = match (r.outcome, r.approvals.is_empty()) {
                (RequestOutcome::Answered, true) => p.muted,
                (RequestOutcome::Answered, false) => p.good,
                (RequestOutcome::Failed, _) => p.warn,
                (RequestOutcome::Blocked, _) => p.bad,
            };
            ui.label(RichText::new(r.summary()).small().color(tone));
            if r.comparable && ui.small_button("Compare").clicked() {
                *compare = Some(r.id.clone());
            }
        });
    }
}

/// An agent's response beside that of the previous run. Returns whether to go back.
fn comparison(ui: &mut Ui, c: &apicraft_engine::RunComparison, p: &Palette) -> bool {
    let back = secondary_button(ui, p, None, "Back to activity").clicked();
    ui.label(RichText::new(c.request.display().to_string()).strong());
    let who = |run: &apicraft_engine::ComparedRun| {
        format!(
            "{} by {}",
            ago(run.at),
            run.agent.as_deref().unwrap_or(UNNAMED_AGENT)
        )
    };
    let Some(previous) = &c.previous else {
        ui.label(RichText::new("There is no earlier run to compare with.").color(p.muted));
        return back;
    };
    ui.label(
        RichText::new(format!(
            "The run {} compared with the one {}",
            who(&c.current),
            who(previous)
        ))
        .color(p.muted),
    );
    if c.hidden > 0 {
        ui.label(
            RichText::new(format!(
                "{} values look like secrets, so the log does not have them and they were not \
                 compared.",
                c.hidden
            ))
            .color(p.muted),
        );
    }
    if c.matches {
        ui.label(RichText::new("✓ Nothing changed.").color(p.good));
    } else {
        changes(ui, &c.changes, p);
    }
    back
}

/// Agent approvals waiting for a person, the policy agents run under, and what they did.
fn agent(ui: &mut Ui, wb: &mut Workbench, p: &Palette, reason: &mut String) {
    if let Some(c) = &wb.agents.comparison {
        if comparison(ui, c, p) {
            wb.agents.comparison = None;
        }
        return;
    }
    let mut decision: Option<(String, bool)> = None;
    let mut compare: Option<String> = None;
    ui.label(RichText::new("Waiting for your approval").strong());
    if wb.agents.approvals.is_empty() {
        ui.label(RichText::new("No agent request is waiting.").color(p.faint));
    } else {
        for a in &wb.agents.approvals {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(mono(&a.method, p.method(&a.method)));
                    ui.label(mono(&a.url, p.text));
                });
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} · {} · {}",
                        a.agent.as_deref().unwrap_or(UNNAMED_AGENT),
                        a.collection,
                        a.environment.as_deref().unwrap_or("no environment"),
                        a.origin,
                        ago(a.created_at)
                    ))
                    .small()
                    .color(p.muted),
                );
                if !a.messages.is_empty() {
                    let count = a.messages.len();
                    let title = if count == 1 {
                        String::from("Sends 1 message:")
                    } else {
                        format!("Sends {count} messages:")
                    };
                    ui.label(RichText::new(title).small().color(p.muted));
                    // All of them, so that nothing is approved unseen.
                    egui::ScrollArea::vertical()
                        .id_salt(("approval-messages", &a.id))
                        .max_height(p.m.control_h * 6.0)
                        .show(ui, |ui| {
                            for message in &a.messages {
                                ui.label(mono(message, p.text));
                            }
                        });
                }
                ui.horizontal(|ui| {
                    if primary_button(ui, p, "Approve", false).clicked() {
                        decision = Some((a.id.clone(), true));
                    }
                    if secondary_button(ui, p, None, "Deny").clicked() {
                        decision = Some((a.id.clone(), false));
                    }
                });
            });
        }
        ui.add(
            egui::TextEdit::singleline(reason)
                .hint_text("Reason for a denial (optional, the agent sees it)")
                .desired_width(f32::INFINITY),
        );
    }

    ui.separator();
    ui.label(RichText::new("Policy").strong());
    match &wb.agents.policy {
        None => {
            ui.label(RichText::new("Open a collection to see its agent policy.").color(p.faint));
        }
        Some((exists, policy)) => {
            let env = wb
                .session
                .active_environment_name()
                .unwrap_or("no environment");
            let lines = policy_lines(policy);
            if !exists {
                ui.label(
                    RichText::new(format!(
                        "No {} in this collection: agents may send any request.",
                        apicraft_engine::POLICY_FILE
                    ))
                    .color(p.warn),
                );
            } else if lines.is_empty() {
                ui.label(RichText::new(format!("No limits for agents in {env}.")).color(p.warn));
            } else {
                ui.label(RichText::new(format!("For {env}:")).color(p.muted));
                for line in lines {
                    ui.label(format!("• {line}"));
                }
            }
        }
    }

    ui.separator();
    ui.label(RichText::new("Recent agent activity").strong());
    if wb.agents.activity.is_empty() {
        ui.label(
            RichText::new("Nothing yet. Agents connect with `apicraft-cli mcp`.").color(p.faint),
        );
    } else {
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for e in &wb.agents.activity {
                    activity(ui, e, p, &mut compare);
                }
            });
    }

    if let Some(id) = compare {
        wb.compare_runs(&id);
    }
    if let Some((id, approve)) = decision {
        let why = (!approve && !reason.trim().is_empty()).then(|| reason.trim().to_string());
        wb.decide_approval(&id, approve, why);
        reason.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apicraft_engine::CookieStore;

    /// Draws one frame of the open dialog without a window, and returns every text with its
    /// place on screen.
    fn frame(
        ctx: &egui::Context,
        wb: &mut Workbench,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        fn texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.pos + t.galley.rect.center().to_vec2(),
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let p = crate::theme::apply(ui);
            show(ui, wb, &p);
        });
        output.textures_delta.clear();
        let mut out = Vec::new();
        for clipped in &output.shapes {
            texts(&clipped.shape, &mut out);
        }
        out
    }

    fn has(texts: &[(String, egui::Pos2)], wanted: &str) -> bool {
        texts.iter().any(|(t, _)| t.contains(wanted))
    }

    fn click(
        ctx: &egui::Context,
        wb: &mut Workbench,
        label: &str,
    ) -> Result<Vec<(String, egui::Pos2)>, String> {
        let pos = frame(ctx, wb, Vec::new())
            .into_iter()
            .find(|(t, _)| t == label)
            .map(|(_, pos)| pos)
            .ok_or_else(|| format!("no '{label}'"))?;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, wb, vec![egui::Event::PointerMoved(pos)]);
        frame(ctx, wb, vec![button(true)]);
        frame(ctx, wb, vec![button(false)]);
        Ok(frame(ctx, wb, Vec::new()))
    }

    #[test]
    fn an_import_shows_its_report() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"C"}"#)?;
        let file = dir.join("shop.json");
        std::fs::write(
            &file,
            r#"{"info": {"name": "Shop"}, "variable": [{"key": "orderId", "value": ""}], "item": [
                {"name": "Health", "request": {"url": "http://api.test/health"}},
                {"name": "Orders", "request": {"url": "http://api.test/orders/{{orderId}}"},
                 "event": [{"listen": "test", "script": {"exec": ["pm.test('ok');"]}}]}]}"#,
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.join("collection")));
        wb.import(vec![file]);
        assert!(
            wb.session
                .active_collection()
                .is_some_and(|c| c.items.len() == 2)
        );

        let ctx = egui::Context::default();
        frame(&ctx, &mut wb, Vec::new());
        let texts = frame(&ctx, &mut wb, Vec::new());
        for wanted in [
            "requests imported",
            "can run as they are",
            "misses orderId; has scripts that do not run",
            "test script, 1 lines of JavaScript",
        ] {
            assert!(has(&texts, wanted), "no '{wanted}' in {texts:?}");
        }
        assert!(!has(&texts, "Health.bru"), "a ready request needs nothing");

        click(&ctx, &mut wb, "Edit environments")?;
        assert!(matches!(wb.dialog, Some(Dialog::Environments { .. })));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn agent_activity_shows_decisions_and_compares_runs() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        std::thread::spawn(move || {
            for (n, socket) in listener.incoming().flatten().enumerate() {
                let mut reader = std::io::BufReader::new(socket);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                let _ = write!(
                    reader.into_inner(),
                    "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{{\"total\":{n}}}"
                );
            }
        });
        let dir = std::env::temp_dir().join(format!("apicraft_ui_activity_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(
            root.join(apicraft_engine::POLICY_FILE),
            r#"{"default": {"deny_methods": ["DELETE"]}}"#,
        )?;
        for method in ["get", "delete"] {
            std::fs::write(
                root.join(format!("{method}.bru")),
                format!("{method} {{\n  url: http://127.0.0.1:{port}/x\n}}\n"),
            )?;
        }
        // The agent works in a process of its own; only the folder is shared.
        let mut agent = apicraft_engine::EngineSession::default();
        agent.set_agent_dir(dir.join("agent"));
        agent.dispatch(EngineCommand::OpenCollection { path: root.clone() })?;
        agent.enable_agent_mode();
        agent.set_agent_name("bot 1.0");
        for name in ["get", "get", "delete"] {
            let args = serde_json::json!({"path": format!("{name}.bru")});
            agent.dispatch_json("request.run", &args)?;
        }

        let mut wb = Workbench::new();
        wb.session.set_agent_dir(dir.join("agent"));
        assert!(wb.open_collection(root));
        wb.dialog = Some(Dialog::Agent {
            reason: String::new(),
        });
        wb.poll_agents(std::time::Instant::now());
        let ctx = egui::Context::default();
        frame(&ctx, &mut wb, Vec::new());
        let texts = frame(&ctx, &mut wb, Vec::new());
        assert!(has(&texts, "bot 1.0"), "{texts:?}");
        assert!(
            has(&texts, "blocked: DELETE is not allowed for agents"),
            "{texts:?}"
        );

        let texts = click(&ctx, &mut wb, "Compare")?;
        assert!(has(&texts, "res.body.total"), "{texts:?}");
        let texts = click(&ctx, &mut wb, "Back to activity")?;
        assert!(has(&texts, "Recent agent activity"), "{texts:?}");
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn cookies_can_be_viewed_cleared_and_turned_off() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_cookies_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"C"}"#)?;
        let file = dir.join("cookies.json");
        std::fs::write(
            &file,
            r#"{"enabled":true,"environments":{"":[{"name":"sid","value":"s3cr3t-value",
                "domain":"api.test","host_only":true,"path":"/","secure":true,"http_only":true,
                "expires":null}]}}"#,
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.join("collection")));
        wb.session.set_cookie_store(CookieStore::at(file));
        wb.show_cookies(false);

        let ctx = egui::Context::default();
        // The first frame only measures the window.
        frame(&ctx, &mut wb, Vec::new());
        let texts = frame(&ctx, &mut wb, Vec::new());
        assert!(has(&texts, "sid") && has(&texts, "api.test/"), "{texts:?}");
        assert!(has(&texts, "session · Secure · HttpOnly"), "{texts:?}");
        assert!(has(&texts, MASK) && !has(&texts, "s3cr3t-value"));

        let texts = click(&ctx, &mut wb, "Show values")?;
        assert!(has(&texts, "s3cr3t-value"), "{texts:?}");

        // Another process is changing the cookies: a message at once, and nothing is lost.
        let lock = std::fs::File::create(dir.join("cookies.lock"))?;
        lock.lock()?;
        for button in ["Clear all", "Send and store cookies"] {
            wb.notice = None;
            let started = std::time::Instant::now();
            let texts = click(&ctx, &mut wb, button)?;
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            let notice = wb.notice.take().ok_or("no message")?;
            assert!(notice.text.contains("another APICraft process"));
            assert!(has(&texts, "s3cr3t-value"), "{texts:?}");
            assert!(matches!(
                wb.dialog,
                Some(Dialog::Cookies { enabled: true, .. })
            ));
        }
        drop(lock);

        click(&ctx, &mut wb, "Send and store cookies")?;
        assert!(matches!(
            wb.dialog,
            Some(Dialog::Cookies { enabled: false, .. })
        ));

        let texts = click(&ctx, &mut wb, "Clear all")?;
        assert!(has(&texts, "No cookies stored"), "{texts:?}");
        assert!(!has(&texts, "s3cr3t-value"));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    /// A keychain in memory.
    #[derive(Debug, Default)]
    struct Memory(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

    impl apicraft_engine::Keychain for Memory {
        fn max_len(&self) -> usize {
            1000
        }
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            let entries = self.0.lock().map_err(|e| e.to_string())?;
            Ok(entries.get(name).cloned())
        }
        fn write(&self, name: &str, text: &str) -> Result<(), String> {
            let mut entries = self.0.lock().map_err(|e| e.to_string())?;
            entries.insert(name.to_string(), text.to_string());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), String> {
            self.0.lock().map_err(|e| e.to_string())?.remove(name);
            Ok(())
        }
    }

    #[test]
    fn secrets_the_keychain_lost_can_be_started_again() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_lost_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("environments"))?;
        std::fs::create_dir_all(dir.join("config"))?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"S"}"#)?;
        std::fs::write(
            dir.join("environments/dev.bru"),
            "vars:secret [\n  token\n]\n",
        )?;
        // The config folder of another computer: this keychain has no such entry.
        std::fs::write(
            dir.join("config/secrets.store.json"),
            r#"{"version":1,"keychain":{"id":"elsewhere","parts":1}}"#,
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        wb.session
            .set_secret_store(apicraft_engine::SecretStore::at(
                dir.join("config/secrets.json"),
                Ok(std::sync::Arc::new(Memory::default())),
            ));
        assert!(!wb.set_env_var("dev", "token", "s3cr3t-value", true));

        wb.edit_environments();
        let ctx = egui::Context::default();
        frame(&ctx, &mut wb, Vec::new());
        let texts = frame(&ctx, &mut wb, Vec::new());
        assert!(has(&texts, "copied from another computer"), "{texts:?}");
        let texts = click(&ctx, &mut wb, "Start again")?;
        assert!(has(&texts, "No secrets are stored"), "{texts:?}");
        assert!(!has(&texts, "Start again"));
        assert!(wb.set_env_var("dev", "token", "s3cr3t-value", true));
        assert_eq!(wb.session.secret_status().store, "keychain");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_plain_file_is_announced_and_a_secret_can_be_limited()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_secrets_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("environments"))?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"S"}"#)?;
        std::fs::write(dir.join("environments/dev.bru"), "vars {\n  a: 1\n}\n")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        wb.session
            .set_secret_store(apicraft_engine::SecretStore::at(
                dir.join("config/secrets.json"),
                Err(String::from("there is no keychain here")),
            ));
        wb.notice = None;
        assert!(wb.set_env_var("dev", "token", "s3cr3t-value", true));
        let notice = wb.notice.take().ok_or("no notice")?;
        assert!(notice.text.contains("plain text file"), "{notice:?}");
        assert!(notice.text.contains("there is no keychain here"));

        wb.edit_environments();
        let ctx = egui::Context::default();
        frame(&ctx, &mut wb, Vec::new());
        let texts = frame(&ctx, &mut wb, Vec::new());
        assert!(has(&texts, "there is no keychain here"), "{texts:?}");
        assert!(!has(&texts, "s3cr3t-value"));
        let texts = click(&ctx, &mut wb, "any host")?;
        assert!(has(&texts, "Send token only to"), "{texts:?}");
        let Some(Dialog::Environments {
            limit: Some((_, hosts)),
            ..
        }) = &mut wb.dialog
        else {
            return Err("the hosts are not being edited".into());
        };
        *hosts = String::from("api.test, *.x.test");
        let texts = click(&ctx, &mut wb, "Save hosts")?;
        assert!(has(&texts, "api.test, *.x.test"), "{texts:?}");
        assert!(!has(&texts, "Send token only to"));
        assert_eq!(wb.session.secret_status().limits.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
