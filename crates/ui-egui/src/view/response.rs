//! The response viewer.

mod search;

use apicraft_engine::{StreamEnd, StreamKind};
use craft::egui::{self, Align, Key, Layout, Modifiers, RichText, Ui};

use super::{Requests, events};
use crate::icons::{Icon, icon_button};
use crate::live::close_text;
use crate::state::{ResponseSection, Workbench};
use crate::theme::{Palette, mono};
use crate::widgets::{
    badge, chip, code_view, empty_state, human_size, json_layout, pass_mark, section_tabs,
};

/// The response viewer.
pub fn response_panel(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
    let m = p.m;
    let dialog_open = wb.dialog.is_some();
    let Some(tab) = wb.active_mut() else {
        return;
    };
    if tab.running || tab.report.is_none() {
        ui.label(RichText::new("Response").strong().color(p.text));
        ui.separator();
    }
    if tab.running && events::live(ui, p, tab) {
        return;
    }
    if tab.running {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.3).min(m.gap_section * 5.0));
            ui.add(egui::Spinner::new().size(m.icon_md * 2.0).color(p.muted));
            ui.add_space(m.gap_item);
            ui.label(RichText::new("Waiting for the response…").color(p.muted));
        });
        return;
    }
    let Some(report) = tab.report.as_ref() else {
        empty_state(
            ui,
            p,
            Icon::Play,
            "Ready to send",
            if cfg!(target_os = "macos") {
                "Press Cmd+Enter to run this request"
            } else {
                "Press Ctrl+Enter to run this request"
            },
        );
        return;
    };

    // Find in the body. Checked before anything below can take the keys, and only while there
    // is a body to search.
    let search_id = egui::Id::unique(("resp-search", &tab.path));
    let mut find = search::load(ui, search_id);
    if report.response.is_some()
        && !dialog_open
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F))
    {
        tab.response_section = ResponseSection::Body;
        find.open = true;
        find.focus = true;
    }

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = m.gap_inline;
        ui.label(RichText::new("Response").strong().color(p.text));
        if let Some(r) = &report.response {
            let c = p.status(r.status);
            badge(
                ui,
                &format!("{} {}", r.status, r.reason),
                c,
                c.gamma_multiply(0.14),
            );
            chip(ui, p, r.protocol(), p.muted);
            chip(ui, p, &format!("{} ms", r.duration_ms), p.muted);
            chip(ui, p, &human_size(r.body_bytes), p.muted);
            if let Some(stream) = r.stream {
                let color = if stream.end == StreamEnd::Broken {
                    p.bad
                } else {
                    p.muted
                };
                chip(ui, p, stream.end_text(), color);
                if let Some(close) = close_text(r) {
                    chip(ui, p, &close, p.muted);
                }
            }
        } else {
            badge(ui, "No response", p.bad, p.bad_bg);
        }
        let (ok, bad) = report.check_counts();
        if ok + bad > 0 {
            let color = if bad == 0 { p.good } else { p.bad };
            chip(ui, p, &format!("checks {ok}/{}", ok + bad), color);
        }
    });
    let header_count = report.response.as_ref().map_or(0, |r| r.headers.len());
    let stream = report.response.as_ref().and_then(|r| r.stream);
    let checks = report.assertions.len() + report.tests.len();
    let items: Vec<(ResponseSection, &str, Option<usize>, bool)> = ResponseSection::ALL
        .iter()
        .filter(|s| **s != ResponseSection::Events || stream.is_some())
        .map(|s| {
            let count = match s {
                ResponseSection::Events => stream.map(|s| s.count),
                ResponseSection::Headers => Some(header_count),
                ResponseSection::Checks => Some(checks),
                ResponseSection::Body | ResponseSection::Timeline => None,
            };
            let messages = stream.is_some_and(|s| s.kind == StreamKind::Messages);
            let label = match s {
                ResponseSection::Events if messages => "Messages",
                _ => s.label(),
            };
            (*s, label, count, false)
        })
        .collect();
    section_tabs(ui, p, &mut tab.response_section, &items);
    ui.separator();

    if tab.response_section == ResponseSection::Events {
        if let Some(e) = &report.error {
            ui.label(RichText::new(e).color(p.bad));
        }
        events::list(ui, p, &tab.live, &tab.path, false);
        search::store(ui, search_id, find);
        return;
    }

    // The body as shown, and the find bar above the scrolling area so it stays in view.
    let body = report
        .response
        .as_ref()
        .filter(|_| tab.response_section == ResponseSection::Body)
        .map(|r| match r.json() {
            Some(_) => (r.pretty_body(), true),
            None => (r.body.clone(), false),
        });
    if let (Some(r), Some((shown, json))) = (&report.response, &body) {
        if find.open {
            find.refresh(shown);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = m.gap_inline;
            if find.open {
                search::find_bar(ui, p, &mut find);
            } else {
                let format = if *json { "JSON" } else { "Text" };
                ui.label(RichText::new(format).small().color(p.muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Icon::Copy, p.muted, p.hover, "Copy the body").clicked() {
                    req.copy = Some(r.body.clone());
                }
                if !find.open
                    && icon_button(ui, Icon::Search, p.muted, p.hover, "Find (Ctrl+F)").clicked()
                {
                    find.open = true;
                    find.focus = true;
                }
            });
        });
    }

    egui::ScrollArea::both()
        .id_salt(("resp", &tab.path, tab.response_section.label()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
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
            match tab.response_section {
                ResponseSection::Events => {}
                ResponseSection::Body => {
                    if let Some((shown, is_json)) = &body {
                        if shown.is_empty() {
                            ui.label(
                                RichText::new("The server returned an empty body.").color(p.muted),
                            );
                        } else {
                            search::body_view(ui, p, shown, *is_json, &mut find);
                        }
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
                            RichText::new(
                                "No assertions or tests. Add them under Assert and Tests.",
                            )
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
                        ui.add_space(m.gap_section);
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
                            ui.add_space(m.gap_inline);
                            let font = egui::TextStyle::Monospace.resolve(ui.style());
                            let job = json_layout(&sent.body, p, font, ui.available_width());
                            ui.label(job);
                        }
                    }
                    if let Some(r) = &report.response {
                        ui.add_space(m.gap_section);
                        ui.label(
                            mono(
                                format!("{} {} {}", r.protocol(), r.status, r.reason),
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
                        ui.add_space(m.gap_section);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("curl").color(p.muted).small());
                            if ui.small_button("Copy").clicked() {
                                req.copy = Some(curl.clone());
                            }
                        });
                        code_view(ui, p, curl, false);
                    }
                }
            }
        });
    search::store(ui, search_id, find);
}
