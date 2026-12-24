//! `apicraft-cli check`: the result of a collection as text, and as Markdown for a pull request.

use std::fmt::Write as _;

use apicraft_engine::{CheckChange, CheckReport};

/// A comment on GitHub holds 65,536 characters; a long report is cut well before.
const MOST_ROWS: usize = 100;

fn change_text(change: &CheckChange) -> String {
    let kind = change.kind.replace('_', " ");
    match &change.detail {
        Some(detail) => format!("{kind}, {detail}"),
        None => kind,
    }
}

fn summary(report: &CheckReport) -> String {
    format!(
        "{} passed, {} failed, {} changed, {} without a snapshot",
        report.passed, report.failed, report.changed, report.without_snapshot
    )
}

/// The report for a terminal or a build log.
pub fn text(report: &CheckReport) -> String {
    let mut out = String::new();
    for e in &report.entries {
        let status = e
            .status
            .map_or_else(|| String::from("---"), |s| s.to_string());
        let mark = if e.passed { "✓" } else { "✗" };
        let _ = writeln!(
            out,
            "{mark} {status} {}",
            one_line(&e.path.display().to_string())
        );
        for failure in &e.failures {
            let _ = writeln!(out, "    failed: {}", one_line(failure));
        }
        for c in &e.changes {
            let _ = writeln!(
                out,
                "    snapshot: {} {}",
                one_line(&c.path),
                change_text(c)
            );
        }
    }
    let _ = write!(out, "\n{}", summary(report));
    out
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// `text` as code in a table cell, where nothing in it is Markdown or a mention.
fn code(text: &str) -> String {
    let text = one_line(text).replace('`', "'").replace('|', "\\|");
    format!("`{text}`")
}

fn table(out: &mut String, heads: &str, rows: &[String]) {
    let columns = heads.matches('|').count() - 1;
    let _ = writeln!(out, "\n{heads}\n|{}", " --- |".repeat(columns));
    for row in rows.iter().take(MOST_ROWS) {
        let _ = writeln!(out, "{row}");
    }
    if rows.len() > MOST_ROWS {
        let _ = writeln!(out, "\n…and {} more.", rows.len() - MOST_ROWS);
    }
}

/// The report as Markdown.
pub fn markdown(report: &CheckReport) -> String {
    let good = report.failed == 0 && report.changed == 0;
    let mut out = format!(
        "### {} API check: {}{}\n\n{}.\n",
        if good { "✅" } else { "⚠️" },
        code(&report.collection),
        report
            .environment
            .as_ref()
            .map_or_else(String::new, |e| format!(" in {}", code(e))),
        summary(report)
    );
    let path =
        |e: &apicraft_engine::CheckEntry| code(&e.path.display().to_string().replace('\\', "/"));
    let failures: Vec<String> = report
        .entries
        .iter()
        .flat_map(|e| {
            e.failures
                .iter()
                .map(|f| format!("| {} | {} |", path(e), code(f)))
        })
        .collect();
    if !failures.is_empty() {
        out.push_str("\n**Failed**\n");
        table(&mut out, "| Request | What failed |", &failures);
    }
    let changes: Vec<String> = report
        .entries
        .iter()
        .flat_map(|e| {
            e.changes
                .iter()
                .map(|c| format!("| {} | {} | {} |", path(e), code(&c.path), change_text(c)))
        })
        .collect();
    if !changes.is_empty() {
        out.push_str("\n**Different from the snapshot**\n");
        table(&mut out, "| Request | Where | Change |", &changes);
        out.push_str(
            "\nValues are left out, because a response can hold secrets. `apicraft-cli diff` \
             shows them on your machine. If a change is intended, save a new snapshot.\n",
        );
    }
    out
}
