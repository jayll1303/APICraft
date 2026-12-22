//! Hides secret values in what leaves a session: an agent's output, the history, approval files
//! and snapshots.
//!
//! - A value of four or more characters is replaced wherever it appears, also inside a longer
//!   word, and also percent-encoded (any number of times) or escaped as in JSON.
//! - A shorter cookie value would match ordinary text, so it is replaced only where the cookie's
//!   name comes with it: `pin=42`, `pin: 42`, `"pin":"42"`, or a JSON field `pin`. A shorter
//!   value of another secret is left alone.

use serde_json::Value;

use crate::cookies::redact_set_cookie;

/// The shortest value replaced wherever it appears.
const MIN_ANYWHERE: usize = 4;
/// Cookie values shorter than this do not redact the object keys of command output: servers pick
/// them, and an everyday one (`lang=name`) would rename the fields of the output itself.
const COOKIE_KEY_MIN: usize = 16;
/// How many layers of escaping are looked through.
const MAX_LAYERS: usize = 8;

/// One spelling of one secret.
#[derive(Debug, Clone)]
struct Rule {
    label: String,
    value: Vec<u8>,
    /// For a cookie, its name.
    cookie: Option<String>,
    /// Replaced wherever it appears, not only next to the cookie's name.
    anywhere: bool,
    in_output_keys: bool,
}

/// Replaces secret values with `[secret:name]`.
#[derive(Clone)]
pub struct Redactor {
    rules: Vec<Rule>,
    /// The rules that can match at a byte, by that byte.
    starts: Vec<Vec<usize>>,
}

/// Leaves the values out.
impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redactor").finish_non_exhaustive()
    }
}

/// One character of a text, with its escaping removed.
#[derive(Clone, Copy)]
struct Unit {
    bytes: [u8; 4],
    count: usize,
    /// Its length in the text.
    len: usize,
}

impl Unit {
    fn byte(b: u8, len: usize) -> Self {
        Self {
            bytes: [b, 0, 0, 0],
            count: 1,
            len,
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.count]
    }
}

fn hex(text: &[u8], at: usize, digits: usize) -> Option<u32> {
    text.get(at..at + digits)?
        .iter()
        .try_fold(0, |n, b| Some(n * 16 + char::from(*b).to_digit(16)?))
}

fn hex_byte(text: &[u8], at: usize) -> Option<u8> {
    hex(text, at, 2).and_then(|n| u8::try_from(n).ok())
}

/// Reads `%2F`, `%252F`, `\u002f`, `\/`, `\"` and the like as the one character they stand for.
fn unit(text: &[u8], at: usize) -> Option<Unit> {
    let first = *text.get(at)?;
    let plain = Unit::byte(first, 1);
    Some(match first {
        b'%' => {
            let Some(mut b) = hex_byte(text, at + 1) else {
                return Some(plain);
            };
            let mut end = at + 3;
            for _ in 0..MAX_LAYERS {
                match hex_byte(text, end) {
                    Some(next) if b == b'%' => {
                        b = next;
                        end += 2;
                    }
                    _ => break,
                }
            }
            Unit::byte(b, end - at)
        }
        b'\\' => {
            let slashes = text[at..]
                .iter()
                .take(MAX_LAYERS)
                .take_while(|b| **b == b'\\')
                .count();
            let next = at + slashes;
            let len = slashes + 1;
            match text.get(next) {
                Some(b'u') => match hex(text, next + 1, 4).and_then(char::from_u32) {
                    Some(c) => {
                        let mut bytes = [0; 4];
                        let count = c.encode_utf8(&mut bytes).len();
                        Unit {
                            bytes,
                            count,
                            len: len + 4,
                        }
                    }
                    None if slashes > 1 => Unit::byte(b'\\', 2),
                    None => plain,
                },
                Some(c @ (b'"' | b'/')) => Unit::byte(*c, len),
                Some(b'n') => Unit::byte(b'\n', len),
                Some(b'r') => Unit::byte(b'\r', len),
                Some(b't') => Unit::byte(b'\t', len),
                _ if slashes > 1 => Unit::byte(b'\\', 2),
                _ => plain,
            }
        }
        _ => plain,
    })
}

fn unescaped(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(u) = unit(text, at) {
        out.extend_from_slice(u.bytes());
        at += u.len;
    }
    out
}

/// Where `value` ends when `text` has it at `at`, in any spelling.
fn match_at(text: &[u8], at: usize, value: &[u8], ignore_case: bool) -> Option<usize> {
    if text[at..].starts_with(value) {
        return Some(at + value.len());
    }
    let mut end = at;
    let mut rest = value;
    while let Some(expected) = rest.first() {
        let u = unit(text, end)?;
        let read = rest.get(..u.count)?;
        let same = if ignore_case {
            read.eq_ignore_ascii_case(u.bytes())
        } else {
            read == u.bytes()
        };
        if same {
            end += u.len;
            rest = &rest[u.count..];
        } else if text[end] == *expected || (*expected == b' ' && text[end] == b'+') {
            end += 1;
            rest = &rest[1..];
        } else {
            return None;
        }
    }
    Some(end)
}

/// Where the value starts when a name ends at `at`: after `=` or `:`, with the quotes and spaces
/// around it.
fn after_separator(text: &[u8], mut at: usize) -> Option<usize> {
    let mut separated = false;
    for _ in 0..16 {
        let Some(u) = unit(text, at) else { break };
        match u.bytes() {
            [b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\''] => {}
            [b'=' | b':'] if !separated => separated = true,
            _ => break,
        }
        at += u.len;
    }
    separated.then_some(at)
}

fn in_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || !b.is_ascii()
}

struct Span<'a> {
    start: usize,
    end: usize,
    longest: usize,
    label: &'a str,
}

impl Redactor {
    /// Hides `secrets`, given as names and values. Cookies are named `cookie:<name>`.
    #[must_use]
    pub fn new(secrets: &[(String, String)]) -> Self {
        let mut rules: Vec<Rule> = Vec::new();
        for (label, value) in secrets {
            let cookie = label.strip_prefix("cookie:").map(String::from);
            let mut spellings: Vec<Vec<u8>> = Vec::new();
            for text in [value.as_str(), value.trim_matches('"')] {
                for spelling in [text.as_bytes().to_vec(), unescaped(text.as_bytes())] {
                    if !spelling.is_empty() && !spellings.contains(&spelling) {
                        spellings.push(spelling);
                    }
                }
            }
            for value in spellings {
                let anywhere = String::from_utf8_lossy(&value).chars().count() >= MIN_ANYWHERE;
                if anywhere || cookie.is_some() {
                    rules.push(Rule {
                        label: label.clone(),
                        anywhere,
                        in_output_keys: cookie.is_none() || value.len() >= COOKIE_KEY_MIN,
                        cookie: cookie.clone().filter(|name| !name.is_empty()),
                        value,
                    });
                }
            }
        }
        let mut starts: Vec<Vec<usize>> = vec![Vec::new(); 256];
        for (i, rule) in rules.iter().enumerate() {
            let name = rule.cookie.as_deref().map_or(&[][..], str::as_bytes);
            let first = if rule.anywhere { &rule.value } else { name }.first();
            let Some(first) = first.copied() else {
                continue;
            };
            starts[usize::from(first)].push(i);
            // Names match in any case.
            let other = first ^ 0x20;
            if !rule.anywhere && first.is_ascii_alphabetic() {
                starts[usize::from(other)].push(i);
            }
        }
        Self { rules, starts }
    }

    /// The secrets that `rule` finds at `at`: where they start and end.
    fn found(&self, rule: &Rule, text: &str, at: usize, word: bool) -> Option<(usize, usize)> {
        let bytes = text.as_bytes();
        let (start, end) = if rule.anywhere {
            (at, match_at(bytes, at, &rule.value, false)?)
        } else {
            if word {
                return None;
            }
            let name = rule.cookie.as_deref()?;
            let start = after_separator(bytes, match_at(bytes, at, name.as_bytes(), true)?)?;
            if start >= bytes.len() {
                return None;
            }
            let end = match_at(bytes, start, &rule.value, false)?;
            if unit(bytes, end).is_some_and(|u| in_word(u.bytes[0])) {
                return None;
            }
            (start, end)
        };
        (text.is_char_boundary(start) && text.is_char_boundary(end)).then_some((start, end))
    }

    fn replace(&self, text: &str, output_key: bool) -> String {
        let bytes = text.as_bytes();
        let mut spans: Vec<Span<'_>> = Vec::new();
        // The last byte before `at`, unescaped: `%26pin` starts a word at `pin`.
        let mut before = None;
        let mut unit_end = 0;
        let mut unit_last = 0;
        for at in 0..bytes.len() {
            let Some(u) = unit(bytes, at) else { break };
            if at >= unit_end {
                unit_end = at + u.len;
                unit_last = u.bytes[u.count - 1];
            }
            if text.is_char_boundary(at) {
                let word = before.is_some_and(in_word);
                let raw = bytes[at];
                let mut firsts = vec![];
                if !self.starts[usize::from(raw)].is_empty() {
                    firsts.push(raw);
                }
                if u.bytes[0] != raw {
                    firsts.push(u.bytes[0]);
                }
                if raw == b'+' {
                    firsts.push(b' ');
                }
                for i in firsts.iter().flat_map(|b| &self.starts[usize::from(*b)]) {
                    let rule = &self.rules[*i];
                    if (!output_key || rule.in_output_keys)
                        && let Some((start, end)) = self.found(rule, text, at, word)
                    {
                        spans.push(Span {
                            start,
                            end,
                            longest: end - start,
                            label: &rule.label,
                        });
                    }
                }
            }
            before = Some(if at + 1 == unit_end {
                unit_last
            } else {
                bytes[at]
            });
        }
        if spans.is_empty() {
            return text.to_string();
        }
        // Overlapping secrets go together, under the name of the longest.
        spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        let mut merged: Vec<Span<'_>> = Vec::new();
        for span in spans {
            match merged.last_mut() {
                Some(last) if span.start < last.end => {
                    last.end = last.end.max(span.end);
                    if span.longest > last.longest {
                        last.longest = span.longest;
                        last.label = span.label;
                    }
                }
                _ => merged.push(span),
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for span in merged {
            out.push_str(&text[done..span.start]);
            out.push_str("[secret:");
            out.push_str(span.label);
            out.push(']');
            done = span.end;
        }
        out.push_str(&text[done..]);
        out
    }

    /// `text` without the secrets.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        self.replace(text, false)
    }

    /// What stands in for `text` when it is the value of the cookie `name`, whatever its length.
    fn own_value(&self, name: &str, text: &str) -> Option<String> {
        self.rules
            .iter()
            .find(|rule| {
                rule.cookie
                    .as_deref()
                    .is_some_and(|cookie| cookie.eq_ignore_ascii_case(name))
                    && match_at(text.as_bytes(), 0, &rule.value, false) == Some(text.len())
            })
            .map(|rule| format!("[secret:{}]", rule.label))
    }

    /// The value of the field or header `name`, without the secrets. A cookie's own value goes
    /// whatever its length when the field has the cookie's name.
    #[must_use]
    pub fn clean_field(&self, name: &str, text: &str) -> String {
        self.own_value(name, text)
            .unwrap_or_else(|| self.clean(text))
    }

    /// Replaces the secrets everywhere in `value`. Numbers are covered too: `uid=12345` may come
    /// back as `"id": 12345`. So are booleans, in a field with the cookie's name.
    #[must_use]
    pub fn clean_json(&self, value: Value) -> Value {
        self.clean_named("", value)
    }

    fn clean_named(&self, name: &str, value: Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.clean_field(name, &s)),
            Value::Number(_) => {
                let text = value.to_string();
                let cleaned = self.clean_field(name, &text);
                if cleaned == text {
                    value
                } else {
                    Value::String(cleaned)
                }
            }
            Value::Bool(_) => match self.own_value(name, &value.to_string()) {
                Some(cleaned) => Value::String(cleaned),
                None => value,
            },
            Value::Array(items) => items
                .into_iter()
                .map(|v| self.clean_named(name, v))
                .collect(),
            Value::Object(map) => map
                .into_iter()
                .map(|(k, v)| (self.clean(&k), self.clean_named(&k, v)))
                .collect(),
            Value::Null => value,
        }
    }

    /// A response body without the secrets. JSON stays JSON.
    #[must_use]
    pub fn clean_body(&self, body: &str) -> String {
        if let Ok(value) = serde_json::from_str::<Value>(body) {
            let cleaned = self.clean_json(value.clone());
            if cleaned != value {
                return cleaned.to_string();
            }
        }
        self.clean(body)
    }

    /// Response headers without the secrets. `Set-Cookie` never keeps a value.
    #[must_use]
    pub fn clean_headers(&self, headers: &[(String, String)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(name, value)| {
                let value = if name.eq_ignore_ascii_case("set-cookie") {
                    self.clean(&redact_set_cookie(value))
                } else {
                    self.clean_field(name, value)
                };
                (name.clone(), value)
            })
            .collect()
    }

    /// Replaces the secrets in every string of a command's output, object keys included, so
    /// escaping cannot hide one.
    pub(crate) fn clean_output(&self, value: &mut Value) {
        match value {
            Value::String(s) => *s = self.clean(s),
            Value::Array(items) => items.iter_mut().for_each(|v| self.clean_output(v)),
            Value::Object(map) => {
                for (k, mut v) in std::mem::take(map) {
                    self.clean_output(&mut v);
                    map.insert(self.replace(&k, true), v);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    /// Whether the field `key` is named after a secret: it contains one, or a part of it between
    /// underscores is one.
    pub(crate) fn names_secret(&self, key: &str) -> bool {
        self.clean(key) != key
            || key
                .split('_')
                .any(|part| self.rules.iter().any(|r| r.value == part.as_bytes()))
    }
}

/// Replaces every secret value in `text` with `[secret:name]`, as [`Redactor`] does.
#[must_use]
pub fn redact(text: &str, secrets: &[(String, String)]) -> String {
    Redactor::new(secrets).clean(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn redactor(secrets: &[(&str, &str)]) -> Redactor {
        let secrets: Vec<(String, String)> = secrets
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Redactor::new(&secrets)
    }

    #[test]
    fn hides_every_spelling_of_a_long_value() {
        let r = redactor(&[("cookie:sid", "\"to/ken 1+é\"")]);
        for text in [
            "to/ken 1+é",
            "to%2Fken%201%2B%C3%A9",
            "to%2fken+1%2b%c3%a9",
            "to%25252Fken%25201%252B%25C3%25A9",
            r"to\/ken 1+\u00e9",
            r"to\\\/ken\u00201\u002B\\u00E9",
        ] {
            assert_eq!(r.clean(&format!("x{text}y")), "x[secret:cookie:sid]y");
        }
        // The value itself may be stored encoded.
        let r = redactor(&[("cookie:sid", "a%2Fb%3D%3D")]);
        for text in ["a%2Fb%3D%3D", "a%252Fb%253D%253D", "a/b==", r"a\/b=="] {
            assert_eq!(r.clean(text), "[secret:cookie:sid]");
        }
    }

    #[test]
    fn hides_a_short_value_only_next_to_its_name() {
        let r = redactor(&[("cookie:pin", "42"), ("PORT", "80")]);
        for (text, clean) in [
            ("pin=42", "pin=[secret:cookie:pin]"),
            ("a=1; PIN=42; b", "a=1; PIN=[secret:cookie:pin]; b"),
            ("?x=1%26pin%3D42", "?x=1%26pin%3D[secret:cookie:pin]"),
            (
                r#"{\"pin\": \"42\"}"#,
                r#"{\"pin\": \"[secret:cookie:pin]\"}"#,
            ),
            ("pin: 42.", "pin: [secret:cookie:pin]."),
        ] {
            assert_eq!(r.clean(text), clean);
        }
        for text in [
            "42",
            "spin=42",
            "pin=421",
            "pin 42",
            "count: 42",
            "pin=",
            "80",
        ] {
            assert_eq!(r.clean(text), text);
        }
        assert_eq!(
            r.clean_json(json!({"pin": ["42", 42], "n": 42, "s": "42"})),
            json!({"pin": ["[secret:cookie:pin]", "[secret:cookie:pin]"], "n": 42, "s": "42"})
        );
    }

    #[test]
    fn overlapping_secrets_leave_nothing_behind() {
        let r = redactor(&[("a", "abcdef"), ("b", "defghijk")]);
        assert_eq!(r.clean("-abcdefghijk-"), "-[secret:b]-");
        let r = redactor(&[("cookie:on", "true"), ("empty", "")]);
        assert_eq!(
            r.clean_json(json!({"on": true, "other": true})),
            json!({"on": "[secret:cookie:on]", "other": true})
        );
    }

    #[test]
    fn odd_escapes_stay_readable() {
        let r = redactor(&[("cookie:sid", "secret-value"), ("path", r"C:\new\user")]);
        for text in [
            "%",
            "%2",
            "%zz",
            "\\",
            r"\u12",
            "%25%25%2",
            r"\\\\\\\\\\\\",
            "é%C3",
            "é",
        ] {
            assert_eq!(r.clean(text), text);
        }
        assert_eq!(r.clean(r"C:\new\user"), "[secret:path]");
        assert_eq!(r.clean(r"C:\\new\\user"), "[secret:path]");
    }

    #[test]
    fn bodies_stay_json() {
        let r = redactor(&[("cookie:n", "7")]);
        assert_eq!(r.clean_body(r#"{"n": 7}"#), r#"{"n":"[secret:cookie:n]"}"#);
        assert_eq!(r.clean_body(r#"{ "m": 7 }"#), r#"{ "m": 7 }"#);
        assert_eq!(r.clean_body("n=7"), "n=[secret:cookie:n]");
    }
}
