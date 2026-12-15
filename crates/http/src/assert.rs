//! `assert` rules: `<target>: <operator> <value>` checked against a response.
//!
//! Targets: `res.status`, `res.responseTime`, `res.body`, `res.body.<path>` (dots and `[n]`
//! indexes into JSON), `res.headers.<name>`.
//! Operators: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `in`, `notIn`, `contains`, `notContains`,
//! `startsWith`, `endsWith`, `matches`, `notMatches`, `length`, `between`, `isEmpty`,
//! `isNotEmpty`, `isNull`, `isDefined`, `isUndefined`, `isTruthy`, `isFalsy`, `isJson`,
//! `isNumber`, `isString`, `isBoolean`, `isArray`, `isObject`.

use std::collections::BTreeMap;

use apicraft_core::{KeyValue, interpolate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::HttpResponse;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionOutcome {
    pub expression: String,
    pub expected: String,
    pub passed: bool,
    pub detail: String,
}

/// The parts of a response that assertions and scripts read.
#[derive(Debug, Clone)]
pub struct ResponseView<'a> {
    pub status: u16,
    pub duration_ms: u128,
    pub headers: &'a [(String, String)],
    pub body: &'a str,
    pub json: Option<Value>,
}

impl<'a> ResponseView<'a> {
    #[must_use]
    pub fn of(resp: &'a HttpResponse) -> Self {
        Self {
            status: resp.status,
            duration_ms: resp.duration_ms,
            headers: &resp.headers,
            body: &resp.body,
            json: resp.json(),
        }
    }
}

/// Walks `path` (`a.b[0].c`) into `value`.
#[must_use]
pub fn json_path<'v>(value: &'v Value, path: &str) -> Option<&'v Value> {
    let mut cur = value;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        let (name, rest) = match part.find('[') {
            Some(i) => (&part[..i], &part[i..]),
            None => (part, ""),
        };
        if !name.is_empty() {
            cur = cur.get(name)?;
        }
        let mut rest = rest;
        while let Some(stripped) = rest.strip_prefix('[') {
            let end = stripped.find(']')?;
            let idx: usize = stripped[..end].trim().parse().ok()?;
            cur = cur.get(idx)?;
            rest = &stripped[end + 1..];
        }
    }
    Some(cur)
}

/// The value `target` names, or `None` when it names nothing (`undefined`).
fn resolve_target(target: &str, view: &ResponseView<'_>) -> Option<Value> {
    match target {
        "res.status" | "res.statusCode" => Some(Value::from(view.status)),
        "res.responseTime" => Some(Value::from(
            u64::try_from(view.duration_ms).unwrap_or(u64::MAX),
        )),
        "res.body" => Some(
            view.json
                .clone()
                .unwrap_or_else(|| Value::String(view.body.to_string())),
        ),
        other => {
            if let Some(name) = other.strip_prefix("res.headers.") {
                view.headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| Value::String(v.clone()))
            } else if let Some(path) = other
                .strip_prefix("res.body.")
                .or_else(|| other.strip_prefix("res.body["))
                .map(|p| {
                    if other.starts_with("res.body[") {
                        format!("[{p}")
                    } else {
                        p.to_string()
                    }
                })
            {
                view.json
                    .as_ref()
                    .and_then(|j| json_path(j, &path))
                    .cloned()
            } else {
                None
            }
        }
    }
}

/// The value an expression such as `res.body.token` or `res.headers.etag` names in `view`, as
/// text (`vars:post-response` entries read this way). `None` when it names nothing.
#[must_use]
pub fn resolve_response_value(expr: &str, view: &ResponseView<'_>) -> Option<String> {
    resolve_target(expr.trim(), view).map(|v| as_text(&v))
}

/// Reads a literal on the right of an operator: JSON (numbers, `true`, `"text"`, arrays), else
/// plain text.
fn literal(text: &str) -> Value {
    let t = text.trim();
    if t.is_empty() {
        return Value::String(String::new());
    }
    serde_json::from_str(t).unwrap_or_else(|_| {
        let unquoted = t
            .strip_prefix('\'')
            .and_then(|x| x.strip_suffix('\''))
            .unwrap_or(t);
        Value::String(unquoted.to_string())
    })
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn as_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (as_num(a), as_num(b)) {
        (Some(x), Some(y)) if !matches!(a, Value::Bool(_)) && !matches!(b, Value::Bool(_)) => {
            (x - y).abs() < f64::EPSILON
        }
        _ => as_text(a) == as_text(b),
    }
}

fn length_of(v: &Value) -> Option<usize> {
    match v {
        Value::String(s) => Some(s.chars().count()),
        Value::Array(a) => Some(a.len()),
        Value::Object(o) => Some(o.len()),
        _ => None,
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

fn list_of(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.split(',').map(literal).collect(),
        other => vec![other.clone()],
    }
}

fn contains(hay: &Value, needle: &Value) -> bool {
    match hay {
        Value::Array(items) => items.iter().any(|i| loose_eq(i, needle)),
        Value::Object(map) => map.contains_key(&as_text(needle)),
        other => as_text(other).contains(&as_text(needle)),
    }
}

/// Checks one `target: rule` pair against `view`, after filling `{{vars}}` in the rule.
#[must_use]
pub fn evaluate_assertion(
    target: &str,
    rule: &str,
    view: &ResponseView<'_>,
    vars: &BTreeMap<String, String>,
) -> AssertionOutcome {
    let target = target.trim();
    let rule = interpolate(rule.trim(), vars);
    let (op, arg) = match rule.split_once(char::is_whitespace) {
        Some((op, arg)) => (op.trim(), arg.trim()),
        None => (rule.as_str(), ""),
    };
    let actual = resolve_target(target, view);
    let shown = actual
        .as_ref()
        .map_or_else(|| String::from("undefined"), as_text);
    let expected = literal(arg);

    let result: Result<bool, String> = match op {
        "eq" => Ok(actual.as_ref().is_some_and(|a| loose_eq(a, &expected))),
        "neq" => Ok(!actual.as_ref().is_some_and(|a| loose_eq(a, &expected))),
        "gt" | "gte" | "lt" | "lte" => {
            match (actual.as_ref().and_then(as_num), as_num(&expected)) {
                (Some(a), Some(e)) => Ok(match op {
                    "gt" => a > e,
                    "gte" => a >= e,
                    "lt" => a < e,
                    _ => a <= e,
                }),
                _ => Err(String::from("both sides must be numbers")),
            }
        }
        "between" => {
            let bounds = list_of(&expected);
            match (
                actual.as_ref().and_then(as_num),
                bounds.first().and_then(as_num),
                bounds.get(1).and_then(as_num),
            ) {
                (Some(a), Some(lo), Some(hi)) => Ok(a >= lo && a <= hi),
                _ => Err(String::from(
                    "expected 'between <low>, <high>' with numbers",
                )),
            }
        }
        "in" => Ok(actual
            .as_ref()
            .is_some_and(|a| list_of(&expected).iter().any(|e| loose_eq(a, e)))),
        "notIn" => Ok(!actual
            .as_ref()
            .is_some_and(|a| list_of(&expected).iter().any(|e| loose_eq(a, e)))),
        "contains" => Ok(actual.as_ref().is_some_and(|a| contains(a, &expected))),
        "notContains" => Ok(!actual.as_ref().is_some_and(|a| contains(a, &expected))),
        "startsWith" => Ok(actual
            .as_ref()
            .is_some_and(|a| as_text(a).starts_with(&as_text(&expected)))),
        "endsWith" => Ok(actual
            .as_ref()
            .is_some_and(|a| as_text(a).ends_with(&as_text(&expected)))),
        "matches" | "notMatches" => {
            let pattern = as_text(&expected);
            let pattern = pattern
                .strip_prefix('/')
                .and_then(|p| p.strip_suffix('/'))
                .unwrap_or(&pattern);
            match regex::Regex::new(pattern) {
                Ok(re) => {
                    let hit = actual.as_ref().is_some_and(|a| re.is_match(&as_text(a)));
                    Ok(if op == "matches" { hit } else { !hit })
                }
                Err(e) => Err(format!("bad pattern: {e}")),
            }
        }
        "length" => match (actual.as_ref().and_then(length_of), as_num(&expected)) {
            (Some(len), Some(want)) => Ok((len as f64 - want).abs() < f64::EPSILON),
            (None, _) => Err(String::from("value has no length")),
            _ => Err(String::from("expected a number")),
        },
        "isEmpty" => Ok(actual.as_ref().and_then(length_of) == Some(0)),
        "isNotEmpty" => Ok(actual.as_ref().and_then(length_of).is_some_and(|l| l > 0)),
        "isNull" => Ok(matches!(actual, Some(Value::Null))),
        "isDefined" => Ok(actual.is_some()),
        "isUndefined" => Ok(actual.is_none()),
        "isTruthy" => Ok(truthy(actual.as_ref())),
        "isFalsy" => Ok(!truthy(actual.as_ref())),
        "isJson" => Ok(matches!(actual, Some(Value::Object(_) | Value::Array(_)))),
        "isNumber" => Ok(matches!(actual, Some(Value::Number(_)))),
        "isString" => Ok(matches!(actual, Some(Value::String(_)))),
        "isBoolean" => Ok(matches!(actual, Some(Value::Bool(_)))),
        "isArray" => Ok(matches!(actual, Some(Value::Array(_)))),
        "isObject" => Ok(matches!(actual, Some(Value::Object(_)))),
        other => Err(format!("unknown operator '{other}'")),
    };

    let (passed, detail) = match result {
        Ok(passed) => (
            passed,
            if arg.is_empty() {
                format!("actual: {shown}")
            } else {
                format!("actual: {shown}, expected {op} {arg}")
            },
        ),
        Err(why) => (false, why),
    };
    AssertionOutcome {
        expression: target.to_string(),
        expected: rule.clone(),
        passed,
        detail,
    }
}

/// Checks every enabled assertion.
#[must_use]
pub fn evaluate_assertions(
    assertions: &[KeyValue],
    view: &ResponseView<'_>,
    vars: &BTreeMap<String, String>,
) -> Vec<AssertionOutcome> {
    assertions
        .iter()
        .filter(|kv| kv.enabled && !kv.key.trim().is_empty())
        .map(|kv| evaluate_assertion(&kv.key, &kv.value, view, vars))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(target: &str, rule: &str) -> bool {
        let headers = vec![(
            String::from("Content-Type"),
            String::from("application/json"),
        )];
        let body =
            r#"{"user":{"name":"Ada","tags":["a","b"],"age":36,"nil":null},"items":[{"id":7}]}"#;
        let view = ResponseView {
            status: 201,
            duration_ms: 12,
            headers: &headers,
            body,
            json: serde_json::from_str(body).ok(),
        };
        evaluate_assertion(target, rule, &view, &BTreeMap::new()).passed
    }

    #[test]
    fn operators_cover_common_rules() {
        assert!(check("res.status", "eq 201"));
        assert!(check("res.status", "in 200, 201"));
        assert!(check("res.status", "between 200, 299"));
        assert!(!check("res.status", "lt 200"));
        assert!(check("res.body.user.name", "eq Ada"));
        assert!(check("res.body.user.name", "eq \"Ada\""));
        assert!(check("res.body.user.tags", "contains b"));
        assert!(check("res.body.user.tags", "length 2"));
        assert!(check("res.body.items[0].id", "eq 7"));
        assert!(check("res.body.user.age", "gte 18"));
        assert!(check("res.body.user.nil", "isNull"));
        assert!(check("res.body.user.missing", "isUndefined"));
        assert!(check("res.body", "isJson"));
        assert!(check("res.headers.content-type", "startsWith application/"));
        assert!(check("res.body.user.name", "matches ^A.a$"));
        assert!(check("res.responseTime", "lt 1000"));
        assert!(!check("res.status", "bogus 1"));
    }
}
