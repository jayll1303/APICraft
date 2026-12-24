//! Finds credentials in text: in an imported collection, so they go to the secret store and only a
//! `{{variable}}` is written to the collection, and in what goes into a log.
//!
//! A value counts as a credential when its name says so (`password`, `X-Api-Key`), when it follows
//! `Bearer` or `Basic`, or when it has the shape of a well-known token. A credential without any of
//! these signs cannot be told from ordinary text.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// What replaces a credential in text that nobody sends, such as documentation.
const REMOVED: &str = "[removed]";

/// Whether something called `name` normally holds a credential.
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
    let n: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if ["tokens", "type", "url", "uri", "expiresin", "expiry"]
        .iter()
        .any(|end| n.ends_with(end))
    {
        return false;
    }
    [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "credential",
        "cookie",
        "sessionid",
        "authorization",
    ]
    .iter()
    .any(|part| n.contains(part))
        || (n.contains("auth") && !n.contains("author"))
        || matches!(
            n.as_str(),
            "pwd" | "pass" | "pin" | "otp" | "jwt" | "bearer" | "sid" | "session"
        )
}

/// Whether `word` has the shape of a token some well-known service issues.
fn has_token_shape(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "rk_test_",
        "whsec_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxa-",
        "xoxb-",
        "xoxp-",
        "xoxs-",
        "xapp-",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "SG.",
        "PMAK-",
        "npm_",
        "hf_",
        "shpat_",
        "dop_v1_",
    ];
    if word.len() < 16 || !word.contains(|c: char| c.is_ascii_digit()) {
        return false;
    }
    PREFIXES.iter().any(|p| word.starts_with(p)) || (word.starts_with("eyJ") && word.contains('.'))
}

/// Whether `word` is too long and mixed to be an ordinary word.
fn is_mixed(word: &str, shortest: usize) -> bool {
    word.len() >= shortest
        && word.contains(|c: char| c.is_ascii_digit())
        && word.contains(|c: char| !c.is_ascii_digit())
}

/// `Bearer abc` as `("Bearer ", "abc")`; the scheme is empty when there is none.
fn split_scheme(value: &str) -> (&str, &str) {
    let word = value.split(' ').next().unwrap_or_default();
    let known = ["bearer", "basic", "token", "apikey"]
        .iter()
        .any(|s| word.eq_ignore_ascii_case(s));
    if known && word.len() < value.len() {
        value.split_at(word.len() + 1)
    } else {
        ("", value)
    }
}

/// `text` in pieces: `(true, "{{name}}")` for a variable, `(false, ..)` for what is between.
pub(crate) fn pieces(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start..].find("}}") else {
            break;
        };
        let end = start + len + 2;
        if start > 0 {
            out.push((false, &rest[..start]));
        }
        out.push((true, &rest[start..end]));
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        out.push((false, rest));
    }
    out
}

/// The name in `{{name}}`.
pub(crate) fn variable_name(piece: &str) -> &str {
    piece.trim_start_matches("{{").trim_end_matches("}}").trim()
}

/// The names of the variables in `text`.
pub(crate) fn variables_in(text: &str) -> impl Iterator<Item = &str> {
    pieces(text)
        .into_iter()
        .filter(|(variable, _)| *variable)
        .map(|(_, piece)| variable_name(piece))
}

struct Hit {
    range: Range<usize>,
    /// What to call the variable.
    hint: String,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn skip(bytes: &[u8], mut at: usize, wanted: impl Fn(u8) -> bool) -> usize {
    while bytes.get(at).is_some_and(|b| wanted(*b)) {
        at += 1;
    }
    at
}

/// Where an unquoted value that starts at `at` ends. Variables in it belong to it.
fn bare_end(text: &str, mut at: usize) -> usize {
    let bytes = text.as_bytes();
    while let Some(b) = bytes.get(at) {
        if text[at..].starts_with("{{")
            && let Some(len) = text[at..].find("}}")
        {
            at += len + 2;
        } else if b.is_ascii_whitespace() || b"&,;\"'<>(){}[]\\".contains(b) {
            break;
        } else {
            at += 1;
            while !text.is_char_boundary(at) {
                at += 1;
            }
        }
    }
    at
}

/// The value of the credential whose name ends at `at`: `name=value`, `"name": "value"`, the same
/// inside a JSON string (`\"name\": \"value\"`), or `name: value` when the value is plainly no word.
fn value_after(text: &str, at: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let quote = |b: u8| matches!(b, b'\\' | b'"' | b'\'');
    let after_name = skip(bytes, at, quote);
    let quoted_name = after_name > at;
    let sep = skip(bytes, after_name, |b| b.is_ascii_whitespace());
    let equals = match bytes.get(sep)? {
        b'=' => true,
        b':' => false,
        _ => return None,
    };
    let start = skip(bytes, sep + 1, |b| {
        b == b' ' || b == b'\t' || (quoted_name && b.is_ascii_whitespace())
    });
    let spaced = start > sep + 1;

    let open = skip(bytes, start, |b| b == b'\\');
    if let Some(q @ (b'"' | b'\'')) = bytes.get(open).copied() {
        let layers = open - start;
        let from = open + 1;
        let mut slashes = 0;
        for (i, b) in bytes.iter().enumerate().skip(from) {
            if *b == q
                && (if layers == 0 {
                    slashes % 2 == 0
                } else {
                    slashes <= layers
                })
            {
                return Some(from..i - slashes.min(layers));
            }
            slashes = if *b == b'\\' { slashes + 1 } else { 0 };
        }
        return None;
    }

    let mut from = start;
    let mut end = bare_end(text, from);
    let scheme = split_scheme(&text[from..]).0.len();
    if scheme > 0 && end < from + scheme {
        from += scheme;
        end = bare_end(text, from);
    }
    let value = &text[from..end];
    let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    let plain = value.is_empty() || matches!(value, "true" | "false" | "null");
    let counts = !plain
        && (equals
            || (quoted_name && digits)
            || (spaced && (value.contains("{{") || is_mixed(value, 6))));
    counts.then_some(from..end)
}

/// The password of a URL whose `://` is at `at`.
fn url_password(text: &str, at: usize) -> Option<Range<usize>> {
    let from = at + 3;
    let rest = &text[from..];
    let end = rest
        .find(|c: char| c.is_whitespace() || "/?#\"'<>\\".contains(c))
        .unwrap_or(rest.len());
    let user_info = &rest[..rest[..end].rfind('@')?];
    let password = from + user_info.find(':')? + 1..from + user_info.len();
    (!password.is_empty()).then_some(password)
}

/// The credentials in `text`, in order.
fn find(text: &str) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let mut hits = Vec::new();
    let mut at = 0;
    let mut hit = |range: Range<usize>, hint: &str| {
        let end = range.end;
        hits.push(Hit {
            range,
            hint: hint.to_string(),
        });
        end
    };
    while let Some(b) = bytes.get(at) {
        let rest = &bytes[at..];
        if rest.starts_with(b"{{")
            && let Some(len) = text[at..].find("}}")
        {
            at += len + 2;
            continue;
        }
        if rest.starts_with(b"-----BEGIN ")
            && let Some(end) = text[at..].find("-----END ")
            && text[at..at + end].contains("PRIVATE KEY")
        {
            let close = at + end + 9;
            let close = text[close..]
                .find("-----")
                .map_or(text.len(), |n| close + n + 5);
            at = hit(at..close, "privateKey");
            continue;
        }
        if rest.starts_with(b"://")
            && let Some(password) = url_password(text, at)
        {
            at = hit(password, "password");
            continue;
        }
        if !is_word(*b) {
            at += 1;
            continue;
        }
        let start = at;
        at = skip(bytes, at, is_word);
        let word = &text[start..at];
        if is_secret_name(word) {
            if let Some(value) = value_after(text, at) {
                at = hit(value, word);
                continue;
            }
            // <password>…</password>, also with a namespace and attributes.
            let opens = text[..start]
                .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == ':')
                .ends_with('<');
            if opens
                && let Some(from) = text[at..].find('>').map(|n| at + n + 1)
                && let Some(end) = text[from..].find("</").map(|n| from + n)
                && !text[from..end].contains('<')
                && !text[from..end].trim().is_empty()
            {
                at = hit(from..end, word);
                continue;
            }
        }
        if ["bearer", "basic"]
            .iter()
            .any(|s| word.eq_ignore_ascii_case(s))
        {
            let from = skip(bytes, at, |b| b == b' ');
            let end = skip(bytes, from, |b| is_word(b) || b"~+/=".contains(&b));
            if from > at && is_mixed(&text[from..end], 8) {
                at = hit(from..end, "token");
                continue;
            }
        }
        let word = word.trim_end_matches('.');
        if has_token_shape(word) {
            hit(start..start + word.len(), "token");
        }
    }
    hits
}

/// `text` without the credentials that can be recognised in it by name or shape.
#[must_use]
pub fn remove_secrets(text: &str) -> String {
    Secrets::remove(text)
}

/// A variable name made from `hint`: `X-API-Key` becomes `xApiKey`.
fn camel(hint: &str) -> String {
    let mut out = String::new();
    for word in hint
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let shouted = word.chars().all(|c| !c.is_ascii_lowercase());
        for (i, c) in word.chars().enumerate() {
            out.push(match (i, out.is_empty()) {
                (0, true) => c.to_ascii_lowercase(),
                (0, false) => c.to_ascii_uppercase(),
                _ if shouted => c.to_ascii_lowercase(),
                _ => c,
            });
        }
    }
    if out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out
    } else {
        String::from("secret")
    }
}

/// Moves credentials out of the texts of an import.
#[derive(Debug, Default)]
pub(crate) struct Secrets {
    /// The secret variables made so far, by name.
    pub(crate) made: Vec<(String, String)>,
    /// Variables of the source that hold credentials, because a request uses them as one.
    pub(crate) used: BTreeSet<String>,
    /// Names a new variable cannot have.
    taken: BTreeSet<String>,
    /// The variables the target environments have already, with the value when they all agree.
    existing: BTreeMap<String, Option<String>>,
}

impl Secrets {
    pub(crate) fn new(
        taken: BTreeSet<String>,
        existing: &BTreeMap<String, Option<String>>,
    ) -> Self {
        Self {
            taken,
            existing: existing.clone(),
            ..Self::default()
        }
    }

    /// The variable that holds `value`, made from `hint` when there is none yet.
    fn variable(&mut self, value: &str, hint: &str) -> String {
        if let Some((name, _)) = self.made.iter().find(|(_, v)| v == value) {
            return name.clone();
        }
        let base = camel(hint);
        // Importing the same file again finds the variables of the first time.
        let same = |name: &str, existing: &BTreeMap<String, Option<String>>| {
            existing.get(name).and_then(Option::as_deref) == Some(value)
        };
        let mut name = base.clone();
        let mut n = 2;
        while self.taken.contains(&name)
            || (self.existing.contains_key(&name) && !same(&name, &self.existing))
        {
            name = format!("{base}{n}");
            n += 1;
        }
        self.taken.insert(name.clone());
        self.made.push((name.clone(), value.to_string()));
        name
    }

    /// A credential that the source leaves out: a secret variable still to be set.
    pub(crate) fn missing(&mut self, name: &str) -> String {
        self.used.insert(name.to_string());
        format!("{{{{{name}}}}}")
    }

    /// `value`, all of it a credential, with its literal parts moved to secret variables.
    pub(crate) fn protect(&mut self, value: &str, hint: &str) -> String {
        let (scheme, rest) = split_scheme(value);
        let mut out = String::from(scheme);
        let parts = pieces(rest);
        for (variable, piece) in &parts {
            let connects = parts.len() > 1 && piece.len() <= 16 && piece.ends_with([' ', '=', ':']);
            if *variable {
                self.used.insert(variable_name(piece).to_string());
                out.push_str(piece);
            } else if connects || !piece.contains(char::is_alphanumeric) {
                out.push_str(piece);
            } else {
                let name = self.variable(piece, hint);
                out.push_str(&format!("{{{{{name}}}}}"));
            }
        }
        out
    }

    /// `text` with the credentials in it moved to secret variables.
    pub(crate) fn protect_in(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for hit in find(text) {
            out.push_str(&text[done..hit.range.start]);
            out.push_str(&self.protect(&text[hit.range.clone()], &hit.hint));
            done = hit.range.end;
        }
        out.push_str(&text[done..]);
        out
    }

    /// The value of the field `name`: all of it a credential when the name says so.
    pub(crate) fn protect_field(&mut self, name: &str, value: &str) -> String {
        if is_secret_name(name) || matches!(split_scheme(value).0, "Bearer " | "Basic ") {
            self.protect(value, name)
        } else {
            self.protect_in(value)
        }
    }

    /// `text`, which is not sent, without the credentials that can be recognised on their own.
    pub(crate) fn remove(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for hit in find(text) {
            out.push_str(&text[done..hit.range.start]);
            let (scheme, value) = split_scheme(&text[hit.range.clone()]);
            out.push_str(scheme);
            out.push_str(if pieces(value).iter().all(|(variable, _)| *variable) {
                value
            } else {
                REMOVED
            });
            done = hit.range.end;
        }
        out.push_str(&text[done..]);
        out
    }

    /// The values worth looking for elsewhere, longest first. `sent` leaves out those that are
    /// also ordinary words, which must stay in a URL or body.
    fn known<'a>(&'a self, more: &'a [(String, String)], sent: bool) -> Vec<&'a (String, String)> {
        let mut known: Vec<_> = self
            .made
            .iter()
            .chain(more)
            .filter(|(_, value)| {
                if sent {
                    is_mixed(value, 8)
                } else {
                    value.chars().count() >= 6
                }
            })
            .collect();
        known.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        known
    }

    /// `text`, which is sent, with every known secret value replaced by its variable. `more` are
    /// secrets the source's environments hold.
    pub(crate) fn replace_known(&self, text: &str, more: &[(String, String)]) -> String {
        self.known(more, true)
            .into_iter()
            .fold(text.to_string(), |text, (name, value)| {
                text.replace(value.as_str(), &format!("{{{{{name}}}}}"))
            })
    }

    /// `text`, which is not sent, without any known secret value.
    pub(crate) fn remove_known(&self, text: &str, more: &[(String, String)]) -> String {
        self.known(more, false)
            .into_iter()
            .fold(text.to_string(), |text, (_, value)| {
                text.replace(value.as_str(), REMOVED)
            })
    }

    /// Whether the value of the environment variable `name` belongs in the secret store.
    pub(crate) fn is_secret(&self, name: &str, value: &str) -> bool {
        self.used.contains(name)
            || is_secret_name(name)
            || !find(value).is_empty()
            || self
                .known(&[], true)
                .iter()
                .any(|(_, v)| value.contains(v.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protect(text: &str) -> (String, Vec<(String, String)>) {
        let mut secrets = Secrets::default();
        let out = secrets.protect_in(text);
        (out, secrets.made)
    }

    fn check(text: &str, wanted: &str, values: &[&str]) {
        let (out, made) = protect(text);
        assert_eq!(out, wanted);
        let got: Vec<&str> = made.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(got, values, "in {text}");
    }

    #[test]
    fn finds_credentials_by_name_in_every_notation() {
        check(
            r#"{"user":"ada","password": "p\"w,1","n":1}"#,
            r#"{"user":"ada","password": "{{password}}","n":1}"#,
            &[r#"p\"w,1"#],
        );
        check(
            r#"{"raw":"{\"client_secret\":\"abc\"}"}"#,
            r#"{"raw":"{\"client_secret\":\"{{clientSecret}}\"}"}"#,
            &["abc"],
        );
        check(
            "a=1&password=x&b=2",
            "a=1&password={{password}}&b=2",
            &["x"],
        );
        check(
            r#"<s:password type="t">x y</s:password>"#,
            r#"<s:password type="t">{{password}}</s:password>"#,
            &["x y"],
        );
        check(r#"{"pin": 1234}"#, r#"{"pin": {{pin}}}"#, &["1234"]);
        check(
            r#"login(password: "abc") { id }"#,
            r#"login(password: "{{password}}") { id }"#,
            &["abc"],
        );
        check(
            "https://ada:pw@api.test/x",
            "https://ada:{{password}}@api.test/x",
            &["pw"],
        );
    }

    #[test]
    fn finds_credentials_by_shape() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln";
        check(&format!("see {jwt}."), "see {{token}}.", &[jwt]);
        check(
            "curl -H 'Authorization: Bearer abc12345'",
            "curl -H 'Authorization: Bearer {{authorization}}'",
            &["abc12345"],
        );
        let key = "-----BEGIN PRIVATE KEY-----\nAB\n-----END PRIVATE KEY-----";
        check(key, "{{privateKey}}", &[key]);
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for text in [
            r#"{"max_tokens": 100, "token_type": "bearer", "author": "Ada"}"#,
            r#"{"password": "{{pw}}", "token": null}"#,
            "The token: it is sent as a Bearer token.",
            "https://auth.example.com:8443/oauth/v2",
            "ünïcode – {{ x }} “quotes”",
        ] {
            let (out, made) = protect(text);
            assert_eq!(out, text);
            assert!(made.is_empty(), "{made:?}");
        }
    }

    #[test]
    fn variables_used_as_credentials_are_secret() {
        let mut secrets = Secrets::default();
        assert_eq!(
            secrets.protect_field("Authorization", "Bearer {{jwt_dev}}"),
            "Bearer {{jwt_dev}}"
        );
        assert!(secrets.is_secret("jwt_dev", ""));
        assert!(!secrets.is_secret("baseUrl", "https://api.test"));
        assert!(secrets.is_secret("db", "postgres://a:b@h/x"));
        assert_eq!(
            secrets.protect_field("X-Api-Key", "{{prefix}}abc"),
            "{{prefix}}{{xApiKey}}"
        );
    }

    #[test]
    fn a_taken_name_gets_a_number_and_a_known_value_its_name() {
        let taken = BTreeSet::from([String::from("password")]);
        let existing = BTreeMap::from([
            (String::from("password2"), Some(String::from("other"))),
            (String::from("password3"), Some(String::from("mine"))),
        ]);
        let mut secrets = Secrets::new(taken, &existing);
        assert_eq!(secrets.protect("mine", "password"), "{{password3}}");
        assert_eq!(secrets.protect("mine", "x"), "{{password3}}");
    }
}
