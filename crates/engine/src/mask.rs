//! Hides secret values in what leaves a session: an agent's output, the history, approval files
//! and snapshots.
//!
//! - A cookie value of [`MIN_COOKIE`] or more characters is replaced wherever it appears, also
//!   inside longer text, percent-encoded (any number of times) or escaped as in JSON.
//! - A shorter cookie value is replaced only in `Cookie` and `Set-Cookie` headers. Servers pick
//!   cookie values, and `consent=true`, `theme=dark` or `id=5` are also ordinary content.
//! - A secret the user named (a secret variable, `.env`) is replaced from [`MIN_NAMED`]
//!   characters on.
//!
//! JSON stays JSON. Its strings and keys are cleaned one by one. Any other value (a number, list or
//! object) with a secret of [`MIN_COOKIE`] or more characters in its text becomes a string: that
//! text, cleaned. Shorter secrets replace whole numbers only, so `true` and `91234` stay.
//!
//! JSON that `serde_json` refuses (`1e500`, a lone surrogate, more than about 128 nested levels) is
//! cleaned as plain text, so it may no longer be valid JSON.

mod pieces;

use serde_json::Value;

use crate::cookies::{redact_cookie, redact_set_cookie};

/// The shortest cookie value replaced outside cookie headers. Sixteen characters are what a
/// session id needs for 64 bits of randomness in hex, and frameworks use more. Booleans, words,
/// dates, times in milliseconds and most ids are shorter.
const MIN_COOKIE: usize = 16;
/// The shortest value replaced for a secret the user named.
const MIN_NAMED: usize = 4;
/// How many layers of escaping are looked through.
const MAX_LAYERS: usize = 8;

/// One spelling of one secret.
#[derive(Debug, Clone)]
struct Rule {
    label: String,
    value: Vec<u8>,
    /// Whether it has [`MIN_COOKIE`] or more characters.
    long: bool,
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
fn match_at(text: &[u8], at: usize, value: &[u8]) -> Option<usize> {
    if text[at..].starts_with(value) {
        return Some(at + value.len());
    }
    let mut end = at;
    let mut rest = value;
    while let Some(expected) = rest.first() {
        let u = unit(text, end)?;
        let read = rest.get(..u.count)?;
        if read == u.bytes() {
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

struct Span<'a> {
    start: usize,
    end: usize,
    longest: usize,
    label: &'a str,
    long: bool,
}

/// Takes the spans within `start..end` out of `open`, and tells whether there were any. `open` is
/// sorted by start, and no span in it starts at or after `end`.
///
/// It looks only at spans that start in `start..end`. One that stays reaches past `end`, so it is
/// looked at again only by the values that end inside it: all calls together take no more steps
/// than finding the spans did.
fn settle(open: &mut Vec<(usize, usize)>, start: usize, end: usize) -> bool {
    let inside = open.split_off(open.partition_point(|span| span.0 < start));
    let before = inside.len();
    let past = inside.into_iter().filter(|span| span.1 > end);
    let from = open.len();
    open.extend(past);
    open.len() - from < before
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

impl Redactor {
    /// Hides `secrets`, given as names and values. Cookies are named `cookie:<name>`.
    #[must_use]
    pub fn new(secrets: &[(String, String)]) -> Self {
        let mut rules: Vec<Rule> = Vec::new();
        for (label, value) in secrets {
            let shortest = if label.starts_with("cookie:") {
                MIN_COOKIE
            } else {
                MIN_NAMED
            };
            let bare = value.trim_matches('"');
            // The length without escaping counts: `%7B%7D` is a two-character value.
            let count = String::from_utf8_lossy(&unescaped(bare.as_bytes()))
                .chars()
                .count();
            if count < shortest {
                continue;
            }
            let mut spellings: Vec<Vec<u8>> = Vec::new();
            for text in [value.as_str(), bare] {
                for spelling in [text.as_bytes().to_vec(), unescaped(text.as_bytes())] {
                    if !spellings.contains(&spelling) {
                        spellings.push(spelling);
                    }
                }
            }
            rules.extend(spellings.into_iter().map(|value| Rule {
                label: label.clone(),
                value,
                long: count >= MIN_COOKIE,
            }));
        }
        let mut starts: Vec<Vec<usize>> = vec![Vec::new(); 256];
        for (i, rule) in rules.iter().enumerate() {
            if let Some(first) = rule.value.first() {
                starts[usize::from(*first)].push(i);
            }
        }
        Self { rules, starts }
    }

    /// Where `text` has secrets, by start. They may overlap.
    fn spans(&self, text: &str) -> Vec<Span<'_>> {
        let bytes = text.as_bytes();
        let mut spans: Vec<Span<'_>> = Vec::new();
        for (at, _) in text.char_indices() {
            let Some(u) = unit(bytes, at) else { break };
            let raw = bytes[at];
            let decoded = (u.bytes[0] != raw).then_some(u.bytes[0]);
            let space = (raw == b'+').then_some(b' ');
            for first in [Some(raw), decoded, space].into_iter().flatten() {
                for i in &self.starts[usize::from(first)] {
                    let rule = &self.rules[*i];
                    if let Some(end) = match_at(bytes, at, &rule.value)
                        && text.is_char_boundary(end)
                    {
                        spans.push(Span {
                            start: at,
                            end,
                            longest: end - at,
                            label: &rule.label,
                            long: rule.long,
                        });
                    }
                }
            }
        }
        spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        spans
    }

    /// `text` without the secrets, read as plain text.
    fn clean_text(&self, text: &str) -> String {
        let spans = self.spans(text);
        if spans.is_empty() {
            return text.to_string();
        }
        // Overlapping secrets go together, under the name of the longest.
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

    /// A number in JSON that is a secret of any length, as the string that replaces it.
    fn clean_number(&self, text: &str) -> Option<String> {
        // A number too long for an integer has lost its last digits.
        let float = text
            .parse::<serde_json::Number>()
            .ok()
            .filter(serde_json::Number::is_f64)
            .and_then(|n| n.as_f64());
        self.rules
            .iter()
            .find(|rule| {
                rule.value == text.as_bytes()
                    || (float.is_some()
                        && std::str::from_utf8(&rule.value).is_ok_and(|v| v.parse().ok() == float))
            })
            .map(|rule| quoted(&format!("[secret:{}]", rule.label)))
    }

    /// `text` as JSON without the secrets. None when it is not JSON, or when a long secret takes
    /// up the outermost list or object, so that only [`Self::clean_text`] hides it.
    ///
    /// It works on the text: parsing would drop digits, repeated keys and the order of keys.
    fn clean_if_json(&self, text: &str) -> Option<String> {
        serde_json::from_str::<Value>(text).ok()?;
        let bytes = text.as_bytes();
        let mut long = self
            .spans(text)
            .into_iter()
            .filter(|s| s.long)
            .map(|s| (s.start, s.end))
            .peekable();
        // The long secrets not yet replaced. Each goes with the innermost value that has all of it.
        let mut left: Vec<(usize, usize)> = Vec::new();
        // The lists and objects around `at`: where they start in `text` and in `out`.
        let mut around: Vec<(usize, usize)> = Vec::new();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(first) = bytes.get(at) {
            let start = at;
            at += 1;
            match first {
                b'"' => {
                    while bytes.get(at).is_some_and(|b| *b != b'"') {
                        at += if bytes[at] == b'\\' { 2 } else { 1 };
                    }
                    at += 1;
                }
                b'-' | b'0'..=b'9' => {
                    while bytes.get(at).is_some_and(|b| {
                        matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')
                    }) {
                        at += 1;
                    }
                }
                _ => {}
            }
            while let Some(span) = long.next_if(|span| span.0 < at) {
                left.push(span);
            }
            let raw = text.get(start..at)?;
            match first {
                b'"' => {
                    settle(&mut left, start, at);
                    let string: String = serde_json::from_str(raw).ok()?;
                    let clean = self.clean(&string);
                    if clean == string {
                        out.push_str(raw);
                    } else {
                        out.push_str(&quoted(&clean));
                    }
                }
                b'-' | b'0'..=b'9' => {
                    if settle(&mut left, start, at) {
                        out.push_str(&quoted(&self.clean_text(raw)));
                    } else {
                        out.push_str(self.clean_number(raw).as_deref().unwrap_or(raw));
                    }
                }
                b'{' | b'[' => {
                    around.push((start, out.len()));
                    out.push_str(raw);
                }
                b'}' | b']' => {
                    out.push_str(raw);
                    let (start, from) = around.pop()?;
                    if !around.is_empty() && settle(&mut left, start, at) {
                        out.truncate(from);
                        out.push_str(&quoted(&self.clean_text(text.get(start..at)?)));
                    }
                }
                _ => out.push_str(raw),
            }
        }
        left.is_empty().then_some(out)
    }

    /// `text` without the secrets. A JSON object or list stays one, unless a long secret takes up
    /// all of it.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        if text.trim_start().starts_with(['{', '['])
            && let Some(cleaned) = self.clean_if_json(text)
        {
            return cleaned;
        }
        self.clean_text(text)
    }

    /// Whether `text` holds one of the secrets.
    pub(crate) fn finds(&self, text: &str) -> bool {
        !self.spans(text).is_empty()
    }

    /// A response body without the secrets. JSON of any kind stays JSON.
    #[must_use]
    pub fn clean_body(&self, body: &str) -> String {
        self.clean_if_json(body).unwrap_or_else(|| {
            let clean = self.clean_text(body);
            if serde_json::from_str::<Value>(body).is_ok() {
                quoted(&clean)
            } else {
                clean
            }
        })
    }

    /// `value` without the secrets, as [`Self::clean_body`] does it.
    #[must_use]
    pub fn clean_json(&self, value: Value) -> Value {
        let text = value.to_string();
        let clean = self.clean_body(&text);
        if clean == text {
            return value;
        }
        serde_json::from_str(&clean).unwrap_or(Value::String(clean))
    }

    /// Response headers without the secrets. `Cookie` and `Set-Cookie` never keep a value.
    #[must_use]
    pub fn clean_headers(&self, headers: &[(String, String)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(name, value)| {
                let value = if name.eq_ignore_ascii_case("set-cookie") {
                    self.clean(&redact_set_cookie(value))
                } else if name.eq_ignore_ascii_case("cookie") {
                    self.clean(&redact_cookie(value))
                } else {
                    self.clean(value)
                };
                (name.clone(), value)
            })
            .collect()
    }

    /// Replaces the secrets in every string of a command's output, object keys included. The
    /// numbers are the command's own.
    pub(crate) fn clean_output(&self, value: &mut Value) {
        match value {
            Value::String(s) => *s = self.clean(s),
            Value::Array(items) => items.iter_mut().for_each(|v| self.clean_output(v)),
            Value::Object(map) => {
                for (k, mut v) in std::mem::take(map) {
                    self.clean_output(&mut v);
                    map.insert(self.clean(&k), v);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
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
        let r = redactor(&[("cookie:sid", "\"to/ken 1+é 0123456\"")]);
        for text in [
            "to/ken 1+é 0123456",
            "to%2Fken%201%2B%C3%A9%200123456",
            "to%2fken+1%2b%c3%a9+0123456",
            "to%25252Fken%25201%252B%25C3%25A9 0123456",
            r"to\/ken 1+\u00e9 0123456",
            r"to\\\/ken\u00201\u002B\\u00E9 0123456",
        ] {
            assert_eq!(r.clean(&format!("x{text}y")), "x[secret:cookie:sid]y");
        }
        // The value itself may be stored encoded.
        let r = redactor(&[("cookie:sid", "a%2Fb0123456789c%3D%3D")]);
        for text in [
            "a%2Fb0123456789c%3D%3D",
            "a/b0123456789c==",
            r"a\/b0123456789c==",
        ] {
            assert_eq!(r.clean(text), "[secret:cookie:sid]");
        }
    }

    #[test]
    fn short_cookie_values_show_outside_cookie_headers() {
        let r = redactor(&[
            ("cookie:consent", "true"),
            ("cookie:id", "5"),
            ("cookie:at", "1734850000123"),
            ("cookie:empty", "%7B%22a%22%3A1%7D"),
            ("cookie:edge", "0123456789abcde"),
            ("cookie:sid", "0123456789abcdef"),
        ]);
        for text in [
            "consent=true; id=5",
            "1734850000123",
            r#"{"a":1}"#,
            "0123456789abcde",
        ] {
            assert_eq!(r.clean(text), text);
        }
        assert_eq!(r.clean("0123456789abcdef"), "[secret:cookie:sid]");
        let headers = [("Set-Cookie", "id=5; Path=/"), ("X-Id", "5")]
            .map(|(k, v)| (k.to_string(), v.to_string()));
        let clean = r.clean_headers(&headers);
        assert_eq!(clean[0].1, "id=[secret:cookie:id]; Path=/");
        assert_eq!(clean[1].1, "5");
    }

    #[test]
    fn overlapping_secrets_leave_nothing_behind() {
        let r = redactor(&[("a", "abcdef"), ("b", "defghijk")]);
        assert_eq!(r.clean("-abcdefghijk-"), "-[secret:b]-");
    }

    #[test]
    fn odd_escapes_stay_readable() {
        let r = redactor(&[("token", "secret-value"), ("path", r"C:\new\user")]);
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
    fn json_stays_json() -> Result<(), serde_json::Error> {
        let r = redactor(&[
            ("PIN", "1234"),
            ("DEBUG", "true"),
            ("cookie:big", "12345678901234567890123"),
        ]);
        let body = r#"{"on": true, "pin": 1234, "other": 91234, "s": "x1234",
            "inner": "{\"pin\":1234,\"on\":true}", "big": 12345678901234567890123, "f": 1.5}"#;
        for clean in [r.clean(body), r.clean_body(body)] {
            let clean: Value = serde_json::from_str(&clean)?;
            assert_eq!(
                clean,
                json!({"on": true, "pin": "[secret:PIN]", "other": 91234, "s": "x[secret:PIN]",
                    "inner": r#"{"pin":"[secret:PIN]","on":true}"#, "big": "[secret:cookie:big]",
                    "f": 1.5})
            );
        }
        // A single value, a repeated key, and a body with nothing to hide.
        assert_eq!(r.clean_body("true"), "true");
        assert_eq!(r.clean_body("1234"), r#""[secret:PIN]""#);
        assert_eq!(
            r.clean_body(r#"{"a":"1234","a":1}"#),
            r#"{"a":"[secret:PIN]","a":1}"#
        );
        assert_eq!(
            r.clean_body(r#"{ "b": 7, "a": 1 }"#),
            r#"{ "b": 7, "a": 1 }"#
        );
        assert_eq!(r.clean_body("pin 1234"), "pin [secret:PIN]");
        Ok(())
    }

    const BIG: &str = "4929123456789012";
    const LIST: &str = "[123456789012345]";

    #[test]
    fn a_long_value_that_is_json_itself_is_hidden() -> Result<(), serde_json::Error> {
        let prefs = r#"{"theme":"dark","beta":true}"#;
        let r = redactor(&[("cookie:sid", LIST), ("cookie:prefs", prefs)]);
        assert_eq!(r.clean(LIST), "[secret:cookie:sid]");
        assert_eq!(r.clean(prefs), "[secret:cookie:prefs]");
        // As a string, as text in a string, as JSON in a string, and as JSON.
        for (body, want) in [
            (
                json!({"echo": LIST, "n": 1}),
                json!({"echo": "[secret:cookie:sid]", "n": 1}),
            ),
            (
                json!([format!("sid={LIST};")]),
                json!(["sid=[secret:cookie:sid];"]),
            ),
            (
                json!({"in": format!(r#"{{"a":{LIST},"b":true}}"#)}),
                json!({"in": r#"{"a":"[secret:cookie:sid]","b":true}"#}),
            ),
        ] {
            let clean: Value = serde_json::from_str(&r.clean_body(&body.to_string()))?;
            assert_eq!(clean, want);
            assert_eq!(r.clean_json(body), want);
        }
        let body = format!(r#"{{"user": {{"prefs": {prefs}, "id": 5}}, "list": {LIST}}}"#);
        assert_eq!(
            r.clean_body(&body),
            r#"{"user": {"prefs": "[secret:cookie:prefs]", "id": 5}, "list": "[secret:cookie:sid]"}"#
        );
        assert_eq!(r.clean_body(LIST), r#""[secret:cookie:sid]""#);
        assert_eq!(
            r.clean_json(json!([123_456_789_012_345_u64])),
            "[secret:cookie:sid]"
        );
        Ok(())
    }

    #[test]
    fn a_long_value_inside_a_longer_number_is_hidden() -> Result<(), serde_json::Error> {
        let r = redactor(&[("cookie:sid", BIG), ("PIN", "1234")]);
        // The last two are too long for an integer, or not whole.
        for (number, want) in [
            (format!("9{BIG}7"), "9[secret:cookie:sid]7"),
            (format!("-{BIG}"), "-[secret:cookie:sid]"),
            (format!("1{BIG}00000000"), "1[secret:cookie:sid]00000000"),
            (format!("0.{BIG}"), "0.[secret:cookie:sid]"),
        ] {
            let body = format!(r#"{{"n":{number},"small":91234,"on":true,"none":null}}"#);
            let clean: Value = serde_json::from_str(&r.clean_body(&body))?;
            assert_eq!(
                clean,
                json!({"n": want, "small": 91234, "on": true, "none": null})
            );
        }
        assert_eq!(
            r.clean_json(json!([94_929_123_456_789_012_u64, 7])),
            json!(["9[secret:cookie:sid]", 7])
        );
        Ok(())
    }

    /// Matches that span several values wait until the list around them ends. Looking at all of
    /// them again for every value took minutes here; the bound leaves room for a slow machine.
    #[test]
    fn many_waiting_matches_do_not_slow_cleaning_down() {
        const N: usize = 200_000;
        let zeros = vec!["0"; N].join(",");
        let r = redactor(&[
            ("cookie:flat", "0,0,0,0,0,0,0,0,0"),
            ("cookie:deep", "1]]],[[[1]]],[[[1"),
        ]);
        let started = std::time::Instant::now();
        for list in [
            format!("[{zeros}]"),
            // Lists that end while the matches before them wait.
            format!("[{zeros}{}]", ",[[[]]]".repeat(N)),
            // Matches that start in one nested list and end in another.
            format!("[{}]", vec!["[[[1]]]"; N / 2].join(",")),
        ] {
            let clean = r.clean_body(&format!(r#"{{"list":{list},"n":5}}"#));
            assert!(clean.starts_with(r#"{"list":"["#), "{}", &clean[..40]);
            assert!(clean.ends_with(r#"]","n":5}"#));
            assert!(!clean.contains("0,0,0,0,0,0,0,0,0"));
            assert!(!clean.contains("1]]],[[[1]]],[[[1"));
        }
        let took = started.elapsed();
        assert!(took.as_secs() < 60, "{took:?}");
    }

    #[test]
    fn ordinary_json_is_unchanged() {
        let r = redactor(&[
            ("cookie:sid", BIG),
            ("cookie:list", LIST),
            ("cookie:consent", "true"),
            ("cookie:id", "5"),
            ("DEBUG", "true"),
        ]);
        for text in [
            "true",
            "null",
            "5",
            "[]",
            r#"{ "on": true, "none": null, "id": 5, "f": -1.50e3, "at": 1734850000123 }"#,
            r#"{"a":"\u00e9 \" ]}","a":[1,[2,{"b":[]}]]}"#,
        ] {
            assert_eq!(r.clean_body(text), text);
            assert_eq!(r.clean(&format!("[{text}]")), format!("[{text}]"));
        }
    }

    #[test]
    fn cookie_headers_never_show_a_value() {
        let r = redactor(&[("cookie:id", "5")]);
        let headers = [
            ("Cookie", "id=5; theme=dark;consent=\"true\""),
            ("cookie", "lonely"),
            ("Set-Cookie", "id=5; Path=/"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let clean: Vec<String> = r.clean_headers(&headers).into_iter().map(|h| h.1).collect();
        assert_eq!(
            clean,
            [
                "id=[secret:cookie:id]; theme=[secret:cookie:theme]; consent=[secret:cookie:consent]",
                "[secret:cookie]",
                "id=[secret:cookie:id]; Path=/",
            ]
        );
    }
}
