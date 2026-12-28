//! Finds credentials in text: in an imported collection, so they go to the secret store and only a
//! `{{variable}}` is written to the collection, and in what goes into a log.
//!
//! A value counts as a credential when its name says so (`password`, `X-Api-Key`), when it follows
//! `Bearer` or `Basic`, or when it has the shape of a well-known token. A credential without any of
//! these signs cannot be told from ordinary text.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use aho_corasick::{AhoCorasick, MatchKind};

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
    let scheme = ["bearer ", "basic ", "token ", "apikey "].iter().find(|s| {
        let start = value.get(..s.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(s))
    });
    scheme.map_or(("", value), |s| value.split_at(s.len()))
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

/// Where the last `needle` in a text starts. Without it, every start of something that never ends
/// would search the rest of the text again.
fn last(text: &str, needle: &str) -> usize {
    text.rfind(needle).unwrap_or(0)
}

/// Where an unquoted value that starts at `at` ends. Variables in it belong to it. `closer` is
/// where the last `}}` starts.
fn bare_end(text: &str, mut at: usize, closer: usize) -> usize {
    let bytes = text.as_bytes();
    while let Some(b) = bytes.get(at) {
        if at < closer
            && text[at..].starts_with("{{")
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
/// `closer` is as for [`bare_end`].
fn value_after(text: &str, at: usize, closer: usize) -> Option<Range<usize>> {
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

    if !(equals || quoted_name || spaced) {
        return None;
    }
    let mut from = start;
    let mut end = bare_end(text, from, closer);
    let scheme = split_scheme(&text[from..]).0.len();
    if scheme > 0 && end < from + scheme {
        from += scheme;
        end = bare_end(text, from, closer);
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

/// The private key whose `-----BEGIN ` is at `at`. `closer` is where the last `-----END ` starts.
fn private_key(text: &str, at: usize, closer: usize) -> Option<Range<usize>> {
    let label = at + "-----BEGIN ".len();
    let label_end = label + text[label..].find("-----")?;
    if at >= closer || !text[label..label_end].contains("PRIVATE KEY") {
        return None;
    }
    let close = at + text[at..].find("-----END ")? + "-----END ".len();
    let end = text[close..]
        .find("-----")
        .map_or(text.len(), |n| close + n + 5);
    Some(at..end)
}

/// The text of the XML element whose name is at `name`: `<password>…</password>`, also with a
/// namespace and attributes.
fn element_text(text: &str, name: &Range<usize>) -> Option<Range<usize>> {
    // A name with its namespace is short; looking back further would go over the same text again.
    let before = text.as_bytes()[..name.start].iter().rev().take(128);
    let opens = before
        .copied()
        .find(|b| !(b.is_ascii_alphanumeric() || *b == b':'));
    if opens != Some(b'<') {
        return None;
    }
    // Neither the tag nor the text can hold a `<`, so nothing is looked at twice.
    let tag = &text[name.end..];
    let from = name.end
        + tag
            .find(['<', '>'])
            .filter(|n| tag[*n..].starts_with('>'))?
        + 1;
    let end = from + text[from..].find('<')?;
    (text[end..].starts_with("</") && !text[from..end].trim().is_empty()).then_some(from..end)
}

/// The credentials in `text`, in order. The time it takes is in proportion to the length.
fn find(text: &str) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let (last_variable, last_key) = (last(text, "}}"), last(text, "-----END "));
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
        if at < last_variable
            && rest.starts_with(b"{{")
            && let Some(len) = text[at..].find("}}")
        {
            at += len + 2;
            continue;
        }
        if rest.starts_with(b"-----BEGIN ")
            && let Some(key) = private_key(text, at, last_key)
        {
            at = hit(key, "privateKey");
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
            if let Some(value) = value_after(text, at, last_variable) {
                at = hit(value, word);
                continue;
            }
            if let Some(inner) = element_text(text, &(start..at)) {
                at = hit(inner, word);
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

/// Secret values to look for, all at once: one search takes the same time for one value as for
/// thousands.
pub(crate) struct Known {
    search: Option<AhoCorasick>,
    names: Vec<String>,
}

impl Known {
    /// Of two secrets with the same value the first counts.
    fn new<'a>(secrets: impl Iterator<Item = &'a (String, String)>) -> Self {
        let mut seen = BTreeSet::new();
        let (names, values): (Vec<String>, Vec<&str>) = secrets
            .filter(|(_, value)| seen.insert(value.as_str()))
            .map(|(name, value)| (name.clone(), value.as_str()))
            .unzip();
        let search = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(values)
            .ok()
            .filter(|_| !names.is_empty());
        Self { search, names }
    }

    pub(crate) fn is_in(&self, text: &str) -> bool {
        self.search.as_ref().is_some_and(|s| s.is_match(text))
    }

    /// `text` with every value replaced by what `with` makes of its name.
    fn replace(&self, text: &str, with: impl Fn(&str) -> String) -> String {
        let Some(search) = &self.search else {
            return text.to_string();
        };
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for found in search.find_iter(text) {
            out.push_str(&text[done..found.start()]);
            out.push_str(&with(&self.names[found.pattern()]));
            done = found.end();
        }
        out.push_str(&text[done..]);
        out
    }

    /// `text`, which is sent, with every value replaced by its variable.
    pub(crate) fn as_variables(&self, text: &str) -> String {
        self.replace(text, |name| format!("{{{{{name}}}}}"))
    }

    /// `text`, which is not sent, without the values.
    pub(crate) fn removed(&self, text: &str) -> String {
        self.replace(text, |_| String::from(REMOVED))
    }
}

/// Moves credentials out of the texts of an import.
#[derive(Debug, Default)]
pub(crate) struct Secrets {
    /// The secret variables made so far, by name.
    pub(crate) made: Vec<(String, String)>,
    /// The names of `made`, by value.
    by_value: BTreeMap<String, String>,
    /// The number to try next for a name that is taken. All lower ones are taken as well.
    next: BTreeMap<String, usize>,
    /// Variables of the source that hold credentials, because a request uses them as one.
    pub(crate) used: BTreeSet<String>,
    /// Names a new variable cannot have.
    taken: BTreeSet<String>,
    /// The variables the target environments have already, with the value when they all agree.
    existing: BTreeMap<String, Option<String>>,
    /// The names of those with a value, by value.
    existing_by_value: BTreeMap<String, Vec<String>>,
}

impl Secrets {
    pub(crate) fn new(
        taken: BTreeSet<String>,
        existing: &BTreeMap<String, Option<String>>,
    ) -> Self {
        let mut existing_by_value: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in existing {
            if let Some(value) = value {
                let names = existing_by_value.entry(value.clone()).or_default();
                names.push(name.clone());
            }
        }
        Self {
            taken,
            existing: existing.clone(),
            existing_by_value,
            ..Self::default()
        }
    }

    /// The variable that holds `value`, made from `hint` when there is none yet.
    fn variable(&mut self, value: &str, hint: &str) -> String {
        if let Some(name) = self.by_value.get(value) {
            return name.clone();
        }
        let base = camel(hint);
        let numbered = |n: usize| {
            if n < 2 {
                base.clone()
            } else {
                format!("{base}{n}")
            }
        };
        let mut free = self.next.get(&base).copied().unwrap_or(1);
        while self.taken.contains(&numbered(free)) || self.existing.contains_key(&numbered(free)) {
            free += 1;
        }
        self.next.insert(base.clone(), free);
        // Importing the same file again finds the variables of the first time.
        let same = self.existing_by_value.get(value).into_iter().flatten();
        let same = same
            .filter(|name| !self.taken.contains(*name))
            .filter_map(|name| {
                let n = match name.strip_prefix(&base)? {
                    "" => 1,
                    n => n.parse().ok()?,
                };
                (numbered(n) == **name).then_some(n)
            })
            .min();
        let name = numbered(same.map_or(free, |n| n.min(free)));
        self.taken.insert(name.clone());
        self.by_value.insert(value.to_string(), name.clone());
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

    /// The values worth looking for in what is sent. Those that are also ordinary words are left
    /// out: they must stay in a URL or body. `more` are secrets the source's environments hold.
    pub(crate) fn known_in_sent(&self, more: &[(String, String)]) -> Known {
        let all = self.made.iter().chain(more);
        Known::new(all.filter(|(_, value)| is_mixed(value, 8)))
    }

    /// The values worth looking for in what is not sent.
    pub(crate) fn known_in_unsent(&self, more: &[(String, String)]) -> Known {
        let all = self.made.iter().chain(more);
        Known::new(all.filter(|(_, value)| value.chars().count() >= 6))
    }

    /// Whether the value of the environment variable `name` belongs in the secret store. `known`
    /// is [`Self::known_in_sent`].
    pub(crate) fn is_secret(&self, name: &str, value: &str, known: &Known) -> bool {
        self.used.contains(name)
            || is_secret_name(name)
            || !find(value).is_empty()
            || known.is_in(value)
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
        let known = secrets.known_in_sent(&[]);
        assert!(secrets.is_secret("jwt_dev", "", &known));
        assert!(!secrets.is_secret("baseUrl", "https://api.test", &known));
        assert!(secrets.is_secret("db", "postgres://a:b@h/x", &known));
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

    #[test]
    fn known_values_are_replaced_longest_first() {
        let secrets = Secrets::default();
        let more = [("a", "abcd1234"), ("b", "abcd12345678"), ("c", "abcd1234")]
            .map(|(name, value)| (name.to_string(), value.to_string()));
        let known = secrets.known_in_sent(&more);
        assert_eq!(
            known.as_variables("x=abcd12345678&y=abcd1234"),
            "x={{b}}&y={{a}}"
        );
        assert_eq!(known.removed("abcd1234!"), "[removed]!");
        assert_eq!(
            secrets.known_in_sent(&[]).as_variables("abcd1234"),
            "abcd1234"
        );
    }

    /// Each of these starts something that never ends. Searching the rest of the text for the end
    /// every time took minutes; the bound leaves room for a slow machine.
    #[test]
    fn what_never_ends_does_not_slow_cleaning_down() {
        let started = std::time::Instant::now();
        for start in [
            "{{",
            "{{a",
            "token={{",
            "password: {{ ",
            "-----BEGIN ",
            "-----BEGIN PRIVATE KEY-----",
            "<password ",
            "<password>",
            "token:",
            "token=&",
            "://",
            "Bearer ",
        ] {
            let text = start.repeat(400_000 / start.len());
            let _ = remove_secrets(&text);
            // With one end, after all of them.
            for end in ["}}", "-----END ", ">", "</"] {
                let _ = remove_secrets(&format!("{text}{end}"));
            }
        }
        let took = started.elapsed();
        assert!(took.as_secs() < 30, "{took:?}");
    }
}
