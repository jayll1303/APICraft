//! The request editor: the method and URL bar, and the editor sections.

use apicraft_core::{AuthConfig, HttpMethod, RequestBody};
use craft::egui::{self, Align, Layout, RichText, Ui};

use super::Requests;
use crate::state::{RequestSection, Workbench};
use crate::theme::{Palette, corner, margin, mono};
use crate::widgets::{code_editor, kv_table, section_tabs, send_button};

/// The method, URL and Send row.
pub fn request_bar(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let Some(tab) = wb.active_mut() else {
        return;
    };
    let m = p.m;
    let running = tab.running;
    let bar_h = m.control_h + m.gap_item;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_item;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (label, tip) = if running {
                ("Cancel", "Stop waiting for the server")
            } else {
                ("Send", "Send the request (Ctrl+Enter)")
            };
            if send_button(ui, p, label).on_hover_text(tip).clicked() {
                req.stop = running;
                req.send = !running;
            }
            let frame = p
                .frame_sunken()
                .inner_margin(margin(m.pad_control, 0.0))
                .corner_radius(corner(m.radius_surface));
            frame.show(ui, |ui| {
                // The frame's stroke takes a pixel on each side.
                ui.set_min_size(egui::vec2(ui.available_width(), bar_h - 2.0));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = m.gap_inline;
                    method_select(ui, p, &mut tab.draft.method);
                    ui.separator();
                    let size = egui::TextStyle::Body.resolve(ui.style()).size;
                    ui.add(
                        egui::TextEdit::singleline(&mut tab.draft.url)
                            .id_salt("url")
                            .hint_text("https://api.example.com/{{path}}")
                            .font(egui::FontId::monospace(size))
                            .frame(egui::Frame::new())
                            .min_size(egui::vec2(0.0, bar_h - 2.0))
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(ui.available_width()),
                    );
                });
            });
        });
    });
}

/// The method selector inside the URL bar: the verb in its colour, bold and monospace, on the
/// bar's own surface; the list shows every verb in its colour.
fn method_select(ui: &mut Ui, p: &Palette, method: &mut HttpMethod) {
    let m = p.m;
    let current = method.as_http_verb();
    // The widest verb sets the width so the URL does not move when the verb changes.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let widest = ui
        .painter()
        .layout_no_wrap(
            String::from("OPTIONS"),
            egui::FontId::monospace(font.size),
            p.text,
        )
        .size()
        .x;
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            state.bg_stroke = egui::Stroke::NONE;
        }
        w.inactive.weak_bg_fill = p.sunken;
        w.inactive.bg_fill = p.sunken;
        egui::ComboBox::from_id_salt("method")
            .selected_text(mono(current, p.method(current)).strong())
            .width(widest + m.pad_control * 2.0 + m.icon_sm)
            .show_ui(ui, |ui| {
                for verb in HttpMethod::ALL {
                    let name = verb.as_http_verb();
                    ui.selectable_value(method, *verb, mono(name, p.method(name)).strong());
                }
            })
            .response
            .on_hover_text("Method");
    });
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
        "oauth2" => "OAuth 2",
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
pub fn request_sections(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let Some(tab) = wb.active_mut() else {
        return;
    };
    let d = &tab.draft;
    let enabled = |v: &[apicraft_core::KeyValue]| v.iter().filter(|k| k.enabled).count();
    let items: Vec<(RequestSection, &str, Option<usize>, bool)> = RequestSection::ALL
        .iter()
        .map(|s| {
            let (count, has_content) = match s {
                RequestSection::Params => (
                    Some(enabled(&d.query_params) + enabled(&d.path_params)),
                    false,
                ),
                RequestSection::Headers => (Some(enabled(&d.headers)), false),
                RequestSection::Assert => (Some(enabled(&d.assertions)), false),
                RequestSection::Vars => (
                    Some(enabled(&d.pre_request_vars) + enabled(&d.post_response_vars)),
                    false,
                ),
                RequestSection::Body => (None, d.body != RequestBody::None),
                RequestSection::Auth => (None, d.auth != AuthConfig::None),
                RequestSection::Script => (
                    None,
                    d.pre_request_script.is_some() || d.post_response_script.is_some(),
                ),
                RequestSection::Tests => (None, d.tests_script.is_some()),
                RequestSection::Docs => {
                    (None, d.docs.as_ref().is_some_and(|s| !s.trim().is_empty()))
                }
            };
            (*s, s.label(), count, has_content)
        })
        .collect();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Request").strong().color(p.text));
        ui.add(
            egui::Label::new(
                RichText::new(tab.path.display().to_string())
                    .small()
                    .color(p.muted),
            )
            .truncate(),
        );
    });
    // Keep the common editors on one row and expose the active advanced section by name.
    if ui.available_width() < p.m.control_h * 19.0 {
        ui.horizontal_wrapped(|ui| {
            let (main, more) = items.split_at(4);
            section_tabs(ui, p, &mut tab.section, main);
            let selected = more.iter().find(|item| item.0 == tab.section);
            let title = selected.map_or("More", |item| item.1);
            let color = if selected.is_some() {
                p.accent_text
            } else {
                p.muted
            };
            egui::ComboBox::from_id_salt("advanced-sections")
                .selected_text(RichText::new(title).color(color))
                .width(p.m.control_h * 3.0)
                .show_ui(ui, |ui| {
                    for &(section, label, count, populated) in more {
                        let label = match count {
                            Some(n) if n > 0 => format!("{label}  {n}"),
                            _ if populated => format!("{label}  •"),
                            _ => label.to_string(),
                        };
                        if ui
                            .selectable_value(&mut tab.section, section, label)
                            .clicked()
                        {
                            ui.close();
                        }
                    }
                });
        });
    } else {
        section_tabs(ui, p, &mut tab.section, &items);
    }
    ui.separator();

    if tab.section == RequestSection::Auth {
        super::oauth::token_row(ui, wb, p, req);
    }
    let Some(tab) = wb.active_mut() else {
        return;
    };
    let draft = &mut tab.draft;
    egui::ScrollArea::vertical()
        .id_salt(("req-sections", &tab.path, tab.section.label()))
        .auto_shrink([false, false])
        .show(ui, |ui| match tab.section {
            RequestSection::Params => {
                ui.label(RichText::new("Query parameters").color(p.text).strong());
                kv_table(ui, p, "query", &mut draft.query_params, "name", "value");
                ui.add_space(p.m.gap_section);
                ui.label(RichText::new("Path parameters").color(p.text).strong());
                kv_table(ui, p, "path-params", &mut draft.path_params, ":name in URL", "value");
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
                    AuthConfig::OAuth2(oauth) => super::oauth::settings(ui, p, oauth),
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
