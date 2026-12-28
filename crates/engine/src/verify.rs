//! Verifying an API after a change: snapshots of responses kept next to the collection (and
//! reviewed in Git), a structural diff of a new response against its snapshot, and assertions
//! suggested from a real response.

use std::path::{Path, PathBuf};

use apicraft_core::KeyValue;
use apicraft_http::StreamEnd;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{EngineError, Redactor, RunReport, safe_join};

/// Where snapshots live, relative to the collection root. The loader skips dot folders.
pub const SNAPSHOT_DIR: &str = ".apicraft/snapshots";

/// A saved response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(serialize_with = "crate::slash::path")]
    pub request: PathBuf,
    pub status: u16,
    pub content_type: Option<String>,
    /// The body: JSON when it parses, else the text.
    pub body: Value,
    /// Paths left out of every comparison, such as `res.body.createdAt` or `res.body.items[*].id`.
    #[serde(default)]
    pub ignore: Vec<String>,
    pub taken_at: u64,
}

/// One difference between a snapshot and a new response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// Where, as an assertion path: `res.status`, `res.body.items[0].name`.
    pub path: String,
    /// `added`, `removed`, `changed` or `type_changed`.
    pub kind: &'static str,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// A request's response compared with its snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffReport {
    #[serde(serialize_with = "crate::slash::path")]
    pub request: PathBuf,
    /// No snapshot was found: nothing to compare.
    pub missing_snapshot: bool,
    /// The request got no response (the run's error).
    pub error: Option<String>,
    pub matches: bool,
    pub changes: Vec<Change>,
}

impl DiffReport {
    /// The report for a request that has no snapshot.
    #[must_use]
    pub fn missing(relative: &Path) -> Self {
        Self {
            request: relative.to_path_buf(),
            missing_snapshot: true,
            error: None,
            matches: false,
            changes: Vec::new(),
        }
    }
}

/// The snapshot file of the request at `relative` (a `.bru` path).
///
/// # Errors
/// Fails when `relative` leaves the collection.
pub fn snapshot_path(root: &Path, relative: &Path) -> Result<PathBuf, EngineError> {
    let file = safe_join(&root.join(SNAPSHOT_DIR), relative)?;
    Ok(file.with_extension("json"))
}

fn parse_body(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

/// The body without the `cookies`. They are looked for in the text first, which still has every
/// digit of a long number. `end` is how it ended when it was a stream.
pub(crate) fn clean_body(text: &str, end: Option<StreamEnd>, cookies: &Redactor) -> Value {
    cookies.clean_json(parse_body(&cookies.clean_received(text, end)))
}

/// The snapshot of a finished run, or why there is none. A snapshot is a file in the
/// collection, so `cookies` are left out of all of it.
///
/// # Errors
/// Fails when the run got no response.
pub fn snapshot_of(
    relative: &Path,
    report: &RunReport,
    ignore: Vec<String>,
    cookies: &Redactor,
) -> Result<Snapshot, EngineError> {
    let response = report.response.as_ref().ok_or_else(|| {
        EngineError::Other(format!(
            "no response to snapshot: {}",
            report
                .error
                .as_deref()
                .unwrap_or("the request was not sent")
        ))
    })?;
    Ok(Snapshot {
        request: relative.to_path_buf(),
        status: response.status,
        content_type: response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| cookies.clean(v)),
        body: clean_body(&response.body, response.stream.map(|s| s.end), cookies),
        ignore,
        taken_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    })
}

/// Writes `snapshot` for the collection at `root` and returns the file.
///
/// # Errors
/// Fails when the file cannot be written.
pub fn save_snapshot(root: &Path, snapshot: &Snapshot) -> Result<PathBuf, EngineError> {
    let file = snapshot_path(root, &snapshot.request)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(EngineError::Io)?;
    }
    let text =
        serde_json::to_string_pretty(snapshot).map_err(|e| EngineError::Other(e.to_string()))?;
    std::fs::write(&file, text + "\n").map_err(EngineError::Io)?;
    Ok(file)
}

/// The snapshot of the request at `relative`, if it has one.
///
/// # Errors
/// Fails when the snapshot exists but cannot be read.
pub fn load_snapshot(root: &Path, relative: &Path) -> Result<Option<Snapshot>, EngineError> {
    let file = snapshot_path(root, relative)?;
    if !file.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&file).map_err(EngineError::Io)?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| EngineError::Other(format!("{} is not a snapshot: {e}", file.display())))
}

/// Whether `path` is covered by an ignore pattern: the pattern itself or anything below it,
/// `[*]` matching any array index.
fn ignored(path: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim();
        let mut p = pattern.chars().peekable();
        let mut s = path.chars().peekable();
        loop {
            match (p.peek().copied(), s.peek().copied()) {
                (None, None | Some('.' | '[')) => return true,
                (None, Some(_)) | (Some(_), None) => return false,
                (Some('['), Some('[')) if pattern.contains("[*]") => {
                    // Compare `[*]` with any `[n]`.
                    let star: String = p.clone().take(3).collect();
                    if star == "[*]" {
                        for _ in 0..3 {
                            p.next();
                        }
                        for c in s.by_ref() {
                            if c == ']' {
                                break;
                            }
                        }
                    } else {
                        p.next();
                        s.next();
                    }
                }
                (Some(a), Some(b)) if a == b => {
                    p.next();
                    s.next();
                }
                _ => return false,
            }
        }
    })
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn short(v: &Value) -> String {
    let text = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.chars().count() > 200 {
        let mut cut: String = text.chars().take(200).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

/// A key as it appears in an assertion path, when it can.
fn key_path(base: &str, key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        format!("{base}.{key}")
    } else {
        format!("{base}[\"{key}\"]")
    }
}

fn diff_values(
    path: &str,
    before: &Value,
    after: &Value,
    ignore: &[String],
    out: &mut Vec<Change>,
) {
    if ignored(path, ignore) {
        return;
    }
    match (before, after) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, va) in a {
                let p = key_path(path, k);
                match b.get(k) {
                    Some(vb) => diff_values(&p, va, vb, ignore, out),
                    None if !ignored(&p, ignore) => out.push(Change {
                        path: p,
                        kind: "removed",
                        before: Some(short(va)),
                        after: None,
                    }),
                    None => {}
                }
            }
            for (k, vb) in b {
                let p = key_path(path, k);
                if !a.contains_key(k) && !ignored(&p, ignore) {
                    out.push(Change {
                        path: p,
                        kind: "added",
                        before: None,
                        after: Some(short(vb)),
                    });
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for i in 0..a.len().max(b.len()) {
                let p = format!("{path}[{i}]");
                match (a.get(i), b.get(i)) {
                    (Some(va), Some(vb)) => diff_values(&p, va, vb, ignore, out),
                    (Some(va), None) if !ignored(&p, ignore) => out.push(Change {
                        path: p,
                        kind: "removed",
                        before: Some(short(va)),
                        after: None,
                    }),
                    (None, Some(vb)) if !ignored(&p, ignore) => out.push(Change {
                        path: p,
                        kind: "added",
                        before: None,
                        after: Some(short(vb)),
                    }),
                    _ => {}
                }
            }
        }
        (a, b) if kind_of(a) != kind_of(b) => out.push(Change {
            path: path.to_string(),
            kind: "type_changed",
            before: Some(format!("{} {}", kind_of(a), short(a))),
            after: Some(format!("{} {}", kind_of(b), short(b))),
        }),
        (a, b) if a != b => out.push(Change {
            path: path.to_string(),
            kind: "changed",
            before: Some(short(a)),
            after: Some(short(b)),
        }),
        _ => {}
    }
}

/// What differs between two saved responses, whose bodies are JSON values already.
pub(crate) fn changes(before: &Snapshot, after: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    if before.status != after.status {
        out.push(status_change(before.status, after.status));
    }
    diff_values("res.body", &before.body, &after.body, &[], &mut out);
    out
}

fn status_change(before: u16, after: u16) -> Change {
    Change {
        path: String::from("res.status"),
        kind: "changed",
        before: Some(before.to_string()),
        after: Some(after.to_string()),
    }
}

/// Compares a finished run with `snapshot`, leaving out its ignore list and `extra_ignore`, and
/// with `cookies` replaced as in the snapshot.
#[must_use]
pub fn diff(
    relative: &Path,
    snapshot: &Snapshot,
    report: &RunReport,
    extra_ignore: &[String],
    cookies: &Redactor,
) -> DiffReport {
    let mut out = DiffReport {
        request: relative.to_path_buf(),
        missing_snapshot: false,
        error: None,
        matches: false,
        changes: Vec::new(),
    };
    let Some(response) = &report.response else {
        out.error = Some(
            report
                .error
                .clone()
                .unwrap_or_else(|| String::from("the request was not sent")),
        );
        return out;
    };
    let ignore: Vec<String> = snapshot
        .ignore
        .iter()
        .chain(extra_ignore)
        .cloned()
        .collect();
    if snapshot.status != response.status && !ignored("res.status", &ignore) {
        out.changes
            .push(status_change(snapshot.status, response.status));
    }
    diff_values(
        "res.body",
        &cookies.clean_json(snapshot.body.clone()),
        &clean_body(&response.body, response.stream.map(|s| s.end), cookies),
        &ignore,
        &mut out.changes,
    );
    out.matches = out.changes.is_empty();
    out
}

/// Assertions that hold for this response: its status, and the type of each field of a JSON
/// body (two levels deep; for arrays, that they are arrays and of their first item's fields).
/// They are saved in the request file, so fields named after one of the `cookies` are left out.
pub(crate) fn suggest_assertions(report: &RunReport, cookies: &Redactor) -> Vec<KeyValue> {
    let Some(response) = &report.response else {
        return Vec::new();
    };
    let mut out = vec![KeyValue::new(
        "res.status",
        format!("eq {}", response.status),
        true,
    )];
    let body = parse_body(&response.body);
    if matches!(body, Value::Object(_) | Value::Array(_)) {
        suggest_fields("res.body", &body, 0, cookies, &mut out);
    }
    out
}

fn type_check(v: &Value) -> &'static str {
    match v {
        Value::Null => "isNull",
        Value::Bool(_) => "isBoolean",
        Value::Number(_) => "isNumber",
        Value::String(_) => "isString",
        Value::Array(_) => "isArray",
        Value::Object(_) => "isObject",
    }
}

fn suggest_fields(
    path: &str,
    v: &Value,
    depth: usize,
    cookies: &Redactor,
    out: &mut Vec<KeyValue>,
) {
    match v {
        Value::Object(map) => {
            if depth == 0 {
                out.push(KeyValue::new(path, "isObject", true));
            }
            for (k, child) in map {
                // Keys that need quoting cannot be read by assertion paths.
                if !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || k.is_empty() {
                    continue;
                }
                if cookies.clean(k) != *k {
                    continue;
                }
                let p = format!("{path}.{k}");
                out.push(KeyValue::new(&p, type_check(child), true));
                if depth < 1 {
                    suggest_fields(&p, child, depth + 1, cookies, out);
                }
            }
        }
        Value::Array(items) => {
            if depth == 0 {
                out.push(KeyValue::new(path, "isArray", true));
            }
            if let Some(first @ Value::Object(_)) = items.first() {
                suggest_fields(&format!("{path}[0]"), first, depth + 1, cookies, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apicraft_http::HttpResponse;

    fn report(status: u16, body: &str) -> RunReport {
        RunReport {
            response: Some(HttpResponse {
                status,
                body: body.to_string(),
                ..HttpResponse::default()
            }),
            ..RunReport::default()
        }
    }

    #[test]
    fn diffs_status_fields_and_arrays_with_ignores() -> Result<(), EngineError> {
        let path = Path::new("users/list.bru");
        let before = report(
            200,
            r#"{"items":[{"id":1,"name":"Ada"}],"total":1,"at":"x","gone":true}"#,
        );
        let snap = snapshot_of(
            path,
            &before,
            vec![String::from("res.body.at")],
            &Redactor::new(&[]),
        )?;
        let after = report(
            201,
            r#"{"items":[{"id":9,"name":"Ada"},{"id":2,"name":"Bo"}],"total":"2","at":"y","new":1}"#,
        );
        let d = diff(
            path,
            &snap,
            &after,
            &[String::from("res.body.items[*].id")],
            &Redactor::new(&[]),
        );
        let got: Vec<(String, &str)> = d.changes.iter().map(|c| (c.path.clone(), c.kind)).collect();
        assert_eq!(
            got,
            vec![
                (String::from("res.status"), "changed"),
                (String::from("res.body.gone"), "removed"),
                (String::from("res.body.items[1]"), "added"),
                (String::from("res.body.total"), "type_changed"),
                (String::from("res.body.new"), "added"),
            ]
        );
        assert!(!d.matches);
        assert!(diff(path, &snap, &before, &[], &Redactor::new(&[])).matches);
        Ok(())
    }

    #[test]
    fn ignore_patterns() {
        let pats = vec![String::from("res.body.a"), String::from("res.body.l[*].id")];
        assert!(ignored("res.body.a", &pats));
        assert!(ignored("res.body.a.b", &pats));
        assert!(ignored("res.body.a[2]", &pats));
        assert!(!ignored("res.body.ab", &pats));
        assert!(ignored("res.body.l[12].id", &pats));
        assert!(!ignored("res.body.l[12].name", &pats));
    }

    #[test]
    fn suggests_status_and_field_types() {
        let r = report(
            200,
            r#"{"user":{"name":"Ada","age":3},"tags":[],"odd key":1}"#,
        );
        let got: Vec<String> = suggest_assertions(&r, &Redactor::new(&[]))
            .into_iter()
            .map(|kv| format!("{}: {}", kv.key, kv.value))
            .collect();
        assert_eq!(
            got,
            vec![
                "res.status: eq 200",
                "res.body: isObject",
                "res.body.tags: isArray",
                "res.body.user: isObject",
                "res.body.user.age: isNumber",
                "res.body.user.name: isString",
            ]
        );
        let text = report(500, "oops");
        assert_eq!(suggest_assertions(&text, &Redactor::new(&[])).len(), 1);
    }
}
