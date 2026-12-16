//! The response viewer.

use craft::egui::{self, RichText, Ui};

use super::Requests;
use crate::state::{ResponseSection, Workbench};
use crate::theme::{Palette, mono};
use crate::widgets::{badge, code_view, human_size, json_layout, pass_mark, tab_row};

/// The response viewer.
pub fn response_panel(ui: &mut Ui, wb: &mut Workbench, p: &Palette, req: &mut Requests) {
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
