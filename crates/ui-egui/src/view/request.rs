//! The request editor: the method and URL bar, and the editor sections.

use apicraft_core::{AuthConfig, HttpMethod, RequestBody};
use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::state::{RequestSection, Workbench};
use crate::theme::{Palette, mono};
use crate::widgets::{code_editor, kv_table, tab_row};

/// The method, URL and Send row.
pub fn request_bar(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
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
pub fn request_sections(ui: &mut Ui, wb: &mut Workbench, p: &Palette, _req: &mut Requests) {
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
