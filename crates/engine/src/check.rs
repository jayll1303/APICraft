//! `collection.check`: runs every request once, for its assertions, tests and snapshot alike, and
//! reports the result in a form that can be published, such as in a pull request.
//!
//! A response can hold secrets nobody marked as one, so the report never has a value from it: it
//! says where and how a response changed, not from what to what. Texts that can carry a value
//! (the messages of errors, assertions and scripts) are reduced to what the request file says.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use apicraft_http::{HttpTransport, StreamLimits};
use serde::Serialize;

use crate::verify::{self, Change};
use crate::{EngineError, EngineSession, RunReport};

/// The longest run of letters and digits in a field name that is shown. Longer ones may be ids or
/// tokens used as keys.
const LONGEST_KEY: usize = 16;

/// How a response compares with its snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotState {
    /// The request has no snapshot.
    None,
    Matches,
    Changed,
    /// There is a snapshot, but no response to compare with it.
    NoResponse,
}

/// One difference from a snapshot, without the values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckChange {
    /// Where, as an assertion path. Field names that may be a secret are shortened to `…`.
    pub path: String,
    /// `added`, `removed`, `changed` or `type_changed`.
    pub kind: &'static str,
    /// The status codes or types before and after.
    pub detail: Option<String>,
}

/// The result of one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckEntry {
    #[serde(serialize_with = "crate::slash::path")]
    pub path: PathBuf,
    pub status: Option<u16>,
    /// A response came, and every assertion, test and script passed.
    pub passed: bool,
    /// What did not pass.
    pub failures: Vec<String>,
    pub snapshot: SnapshotState,
    pub changes: Vec<CheckChange>,
}

/// The result of a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub collection: String,
    pub environment: Option<String>,
    pub entries: Vec<CheckEntry>,
    pub passed: usize,
    pub failed: usize,
    /// How many responses differ from their snapshot.
    pub changed: usize,
    /// How many requests have no snapshot.
    pub without_snapshot: usize,
}

/// `path` with the field names left out that may be a secret: long mixes of letters and digits,
/// and names that are no plain word.
fn public_path(path: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let mixed = word.contains(|c: char| c.is_ascii_digit())
            && word.contains(|c: char| c.is_ascii_alphabetic());
        out.push_str(if word.len() >= LONGEST_KEY && mixed {
            "…"
        } else {
            word.as_str()
        });
        word.clear();
    };
    let mut rest = path;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("[\"") {
            flush(&mut word, &mut out);
            out.push_str("[\"…\"]");
            // The name can hold `"]` itself; what follows it then is hidden as well.
            rest = rest.rfind("\"]").map_or("", |end| &rest[end + 2..]);
            continue;
        }
        if matches!(c, '.' | '[' | ']') {
            flush(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut word, &mut out);
    out
}

fn public_change(change: &Change) -> CheckChange {
    let type_of = |text: &Option<String>| {
        text.as_deref()
            .and_then(|t| t.split(' ').next())
            .unwrap_or_default()
            .to_string()
    };
    let detail = if change.path == "res.status" {
        change.before.clone().zip(change.after.clone())
    } else if change.kind == "type_changed" {
        Some((type_of(&change.before), type_of(&change.after)))
    } else {
        None
    };
    CheckChange {
        path: public_path(&change.path),
        kind: change.kind,
        detail: detail.map(|(before, after)| format!("{before} → {after}")),
    }
}

/// `error` without what may be a value: only network errors keep their message.
fn public_error(error: &str) -> &str {
    let kept = ["network I/O error", "TLS error", "request timed out"];
    if kept.iter().any(|k| error.starts_with(k)) {
        return error;
    }
    error
        .split([':', '\'', '"'])
        .next()
        .unwrap_or_default()
        .trim()
}

impl<T: HttpTransport + 'static> EngineSession<T> {
    /// Runs the requests in `folder` (all without one) and compares each response with its
    /// snapshot, if it has one.
    pub(crate) fn check_collection(
        &mut self,
        folder: Option<&Path>,
    ) -> Result<CheckReport, EngineError> {
        let (collection, root) = {
            let col = self.collection()?;
            (col.name.clone(), col.root.clone())
        };
        let mut entries = Vec::new();
        for path in self.runner_paths(folder)? {
            let snapshot = verify::load_snapshot(&root, &path)?;
            let failures_of = self.known_checks(&path)?;
            let report = self.run(&path, None, &BTreeMap::new(), StreamLimits::default())?;
            let (state, changes) = match &snapshot {
                None => (SnapshotState::None, Vec::new()),
                Some(_) if report.response.is_none() => (SnapshotState::NoResponse, Vec::new()),
                Some(snapshot) => {
                    let diff = verify::diff(&path, snapshot, &report, &[], &self.file_redactor());
                    let state = if diff.matches {
                        SnapshotState::Matches
                    } else {
                        SnapshotState::Changed
                    };
                    (state, diff.changes.iter().map(public_change).collect())
                }
            };
            let secrets = self.redactor();
            entries.push(CheckEntry {
                path,
                status: report.response.as_ref().map(|r| r.status),
                passed: report.passed(),
                failures: failures_of
                    .failures(&report)
                    .iter()
                    .map(|f| secrets.clean(f))
                    .collect(),
                snapshot: state,
                changes,
            });
        }
        let count = |wanted: fn(&CheckEntry) -> bool| entries.iter().filter(|e| wanted(e)).count();
        Ok(CheckReport {
            collection,
            environment: self.active_environment_name().map(String::from),
            passed: count(|e| e.passed),
            failed: count(|e| !e.passed),
            changed: count(|e| e.snapshot == SnapshotState::Changed),
            without_snapshot: count(|e| e.snapshot == SnapshotState::None),
            entries,
        })
    }

    /// The checks of the request at `path` as its files have them.
    fn known_checks(&self, path: &Path) -> Result<KnownChecks, EngineError> {
        let col = self.collection()?;
        let item = col
            .item(path)
            .ok_or_else(|| EngineError::RequestNotFound(path.display().to_string()))?;
        Ok(KnownChecks {
            assertions: col
                .effective_request(path, &item.request)
                .assertions
                .iter()
                .filter(|a| a.enabled)
                .map(|a| format!("{}: {}", a.key.trim(), a.value.trim()))
                .collect(),
            tests: col
                .configs_for(path)
                .iter()
                .filter_map(|c| c.tests_script.clone())
                .chain(item.request.tests_script.clone())
                .collect(),
        })
    }
}

/// The checks of a request as written, with `{{variables}}` instead of their values.
struct KnownChecks {
    assertions: Vec<String>,
    tests: Vec<String>,
}

impl KnownChecks {
    /// What did not pass in `report`.
    fn failures(&self, report: &RunReport) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(error) = &report.error {
            out.push(format!("no response: {}", public_error(error)));
        }
        for (i, _) in report
            .assertions
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.passed)
        {
            out.push(match self.assertions.get(i) {
                Some(written) => format!("assertion {written}"),
                None => String::from("an assertion"),
            });
        }
        for test in report.tests.iter().filter(|t| !t.passed) {
            // A name put together by the script can hold anything.
            out.push(if self.tests.iter().any(|t| t.contains(&test.name)) {
                format!("test \"{}\"", test.name)
            } else {
                String::from("a test")
            });
        }
        if !report.script_errors.is_empty() {
            out.push(format!("{} script errors", report.script_errors.len()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_show_no_key_that_may_be_a_secret() {
        for (from, to) in [
            ("res.body.items[0].name", "res.body.items[0].name"),
            ("res.body.sk0live1abcdefgh2.x", "res.body.….x"),
            ("res.body[\"a b\"].x", "res.body[\"…\"].x"),
            ("res.body[\"a\"].b[\"c\"].d", "res.body[\"…\"].d"),
            (
                "res.body.organization_members",
                "res.body.organization_members",
            ),
        ] {
            assert_eq!(public_path(from), to);
        }
    }

    #[test]
    fn errors_show_no_value() {
        for (from, to) in [
            ("invalid URL: http://h/?token=x", "invalid URL"),
            ("cannot read body file 'x': gone", "cannot read body file"),
            (
                "network I/O error: Connection refused",
                "network I/O error: Connection refused",
            ),
        ] {
            assert_eq!(public_error(from), to);
        }
    }
}
