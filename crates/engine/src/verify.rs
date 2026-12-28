//! Verifying an API after a change: snapshots of responses kept next to the collection (and
//! reviewed in Git), a structural diff of a new response against its snapshot, and assertions
//! suggested from a real response.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use apicraft_core::KeyValue;
use apicraft_http::StreamInfo;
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
/// digit of a long number. `stream` is what it came to when it was a stream.
pub(crate) fn clean_body(text: &str, stream: Option<StreamInfo>, cookies: &Redactor) -> Value {
    cookies.clean_json(parse_body(&cookies.clean_received(text, stream)))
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
        body: clean_body(&response.body, response.stream, cookies),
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

/// The parts of `text` around the secrets in it that have no value here; none when there is no
/// such secret. `known` are the names of those that have one; without it, all have.
fn around_unknown<'t>(text: &'t str, known: Option<&BTreeSet<String>>) -> Option<Vec<&'t str>> {
    const START: &str = "[secret:";
    let known = known?;
    let mut parts = Vec::new();
    let (mut from, mut at) = (0, 0);
    while let Some(found) = text[at..].find(START) {
        let start = at + found;
        let name = start + START.len();
        let Some(length) = text[name..].find(']') else {
            break;
        };
        at = name + length + 1;
        if !known.contains(&text[name..name + length]) {
            parts.push(&text[from..start]);
            from = at;
        }
    }
    (from > 0).then(|| {
        parts.push(&text[from..]);
        parts
    })
}

/// Whether `text` is `parts` with something between each two.
fn fits(parts: &[&str], text: &str) -> bool {
    let [first, middle @ .., last] = parts else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    for part in middle {
        let hidden = rest.chars().next().map_or(0, char::len_utf8);
        let Some(found) = rest[hidden..].find(part).filter(|_| hidden > 0) else {
            return false;
        };
        rest = &rest[hidden + found + part.len()..];
    }
    rest.strip_suffix(last)
        .is_some_and(|hidden| !hidden.is_empty())
}

/// Whether `after` may be what `before`, a text of a snapshot, was before secrets without a value
/// here were left out of it.
fn same_but_unknown(before: &str, after: &Value, known: Option<&BTreeSet<String>>) -> bool {
    let Some(parts) = around_unknown(before, known) else {
        return false;
    };
    let Value::String(after) = after else {
        // A secret in a number, a list or an object made a text of it.
        return fits(&parts, &after.to_string());
    };
    if fits(&parts, after) {
        return true;
    }
    // JSON inside a text: a number in it became a text there.
    let json = |text: &str| {
        serde_json::from_str::<Value>(text)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
    };
    let (Some(before), Some(after)) = (json(before), json(after)) else {
        return false;
    };
    let mut out = Vec::new();
    diff_values("", &before, &after, &[], known, &mut out);
    out.is_empty()
}

fn diff_values(
    path: &str,
    before: &Value,
    after: &Value,
    ignore: &[String],
    known: Option<&BTreeSet<String>>,
    out: &mut Vec<Change>,
) {
    if ignored(path, ignore) {
        return;
    }
    match (before, after) {
        (Value::String(a), b) if before != b && same_but_unknown(a, b, known) => {}
        (Value::Object(a), Value::Object(b)) => {
            // The keys of `b` that stand for a key of `a` with an unknown secret in it.
            let mut paired = BTreeSet::new();
            for (k, va) in a {
                let p = key_path(path, k);
                let same = b.get(k).or_else(|| {
                    let parts = around_unknown(k, known)?;
                    let (key, value) = b.iter().find(|(other, _)| {
                        !a.contains_key(*other) && !paired.contains(other) && fits(&parts, other)
                    })?;
                    paired.insert(key);
                    Some(value)
                });
                match same {
                    Some(vb) => diff_values(&p, va, vb, ignore, known, out),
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
                if !a.contains_key(k) && !paired.contains(k) && !ignored(&p, ignore) {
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
                    (Some(va), Some(vb)) => diff_values(&p, va, vb, ignore, known, out),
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
    diff_values("res.body", &before.body, &after.body, &[], None, &mut out);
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
/// with `cookies` replaced as in the snapshot. A secret in the snapshot whose name is not one of
/// `known` has no value here: whatever the response has in its place is no change.
#[must_use]
pub fn diff(
    relative: &Path,
    snapshot: &Snapshot,
    report: &RunReport,
    extra_ignore: &[String],
    cookies: &Redactor,
    known: &BTreeSet<String>,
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
        &clean_body(&response.body, response.stream, cookies),
        &ignore,
        Some(known),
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
            &BTreeSet::new(),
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
        assert!(
            diff(
                path,
                &snap,
                &before,
                &[],
                &Redactor::new(&[]),
                &BTreeSet::new()
            )
            .matches
        );
        Ok(())
    }

    #[test]
    fn a_secret_without_a_value_here_is_no_change() -> Result<(), EngineError> {
        let path = Path::new("a.bru");
        let secrets = [
            (String::from("key"), String::from("fixture-key-1")),
            (String::from("number"), String::from("9876543210123456")),
        ];
        let body = r#"{"text":"Bearer fixture-key-1, for fixture-key-1!","n":9876543210123456,
            "nested":"{\"n\":9876543210123456,\"b\":1}","by":{"fixture-key-1":1},"other":"x"}"#;
        let snap = snapshot_of(
            path,
            &report(200, body),
            Vec::new(),
            &Redactor::new(&secrets),
        )?;
        assert!(!snap.body.to_string().contains("fixture-key-1"));
        let paths = |response: &str, known: &[(String, String)]| -> Vec<String> {
            let names = known.iter().map(|(name, _)| name.clone()).collect();
            let redactor = Redactor::new(known);
            let d = diff(path, &snap, &report(200, response), &[], &redactor, &names);
            d.changes.into_iter().map(|c| c.path).collect()
        };
        assert!(paths(body, &[]).is_empty(), "{:?}", paths(body, &[]));
        assert!(paths(body, &secrets).is_empty());
        assert!(paths(body, &secrets[..1]).is_empty());
        // Another computer may well have another key.
        assert!(paths(&body.replace("fixture-key-1", "an ü key"), &[]).is_empty());

        // What is around the secret still counts, and so does everything else.
        let changed = body
            .replace("Bearer", "Basic")
            .replace(r#"\"b\":1"#, r#"\"b\":2"#)
            .replace(r#""other":"x""#, r#""other":"y","new":1"#);
        let mut got = paths(&changed, &[]);
        got.sort();
        assert_eq!(
            got,
            [
                "res.body.nested",
                "res.body.new",
                "res.body.other",
                "res.body.text"
            ]
        );
        // A secret that has a value here must be in the response.
        let without = body.replace("Bearer fixture-key-1", "Bearer something");
        assert_eq!(paths(&without, &secrets), ["res.body.text"]);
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
