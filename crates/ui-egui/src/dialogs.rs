//! The workbench's dialogs, drawn as egui windows over the body.

use std::path::{Path, PathBuf};

use apicraft_core::HttpMethod;
use apicraft_engine::{EngineCommand, MASK};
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
        } => environments(
            &ctx, wb, p, selected, new_env, new_key, new_value, new_secret,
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
        Dialog::Agent { reason } => {
            let mut open = true;
            panel(&ctx, "Agent", [660.0, 460.0])
                .open(&mut open)
                .show(&ctx, |ui| agent(ui, wb, p, reason));
            if open && !escape(ui) {
                Outcome::Keep
            } else {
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
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("diff")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for c in &report.changes {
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

/// Agent approvals waiting for a person, the policy agents run under, and what they did.
fn agent(ui: &mut Ui, wb: &mut Workbench, p: &Palette, reason: &mut String) {
    let mut decision: Option<(String, bool)> = None;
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
                        "{} · {} · {} · {}",
                        a.collection,
                        a.environment.as_deref().unwrap_or("no environment"),
                        a.origin,
                        ago(a.created_at)
                    ))
                    .small()
                    .color(p.muted),
                );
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
                egui::Grid::new("agent-activity")
                    .num_columns(4)
                    .striped(true)
                    .show(ui, |ui| {
                        for e in &wb.agents.activity {
                            let (mark, tone) = if e.ok {
                                ("✓", p.good)
                            } else {
                                ("✗", p.bad)
                            };
                            ui.label(RichText::new(mark).color(tone));
                            ui.label(RichText::new(ago(e.at)).small().color(p.muted));
                            ui.label(mono(&e.command, p.text));
                            ui.label(RichText::new(&e.detail).small().color(p.muted))
                                .on_hover_text(&e.args);
                            ui.end_row();
                        }
                    });
            });
    }

    if let Some((id, approve)) = decision {
        let why = (!approve && !reason.trim().is_empty()).then(|| reason.trim().to_string());
        wb.decide_approval(&id, approve, why);
        reason.clear();
    }
}
