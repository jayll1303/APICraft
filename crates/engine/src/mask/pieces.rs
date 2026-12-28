//! Secrets that a stream sends in pieces.
//!
//! A server can end one event in the middle of a secret and go on in the next, so that neither
//! has the secret. The pieces that a reader would put together again are therefore joined and
//! searched as one text: the data of all events and of the events of one name, their ids, names
//! and comments, and, where the data is JSON, the values at one place of it from event to event.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use apicraft_http::{HttpResponse, StreamEnd};
use serde::de::IgnoredAny;

use super::{Redactor, quoted, unit};

/// The shortest start of a secret that is hidden at the end of a stream that was cut off.
const MIN_START: usize = 3;
/// The most characters that one character of a secret takes up when it is escaped.
const MAX_ESCAPED: usize = 12;

/// Pieces of a stream, joined.
#[derive(Default)]
struct Lane {
    text: String,
    parts: Vec<Part>,
}

/// A piece in a [`Lane`]. What lies between two of them is not in the stream.
#[derive(Clone, Copy)]
struct Part {
    /// Where it is in the lane.
    at: usize,
    /// Where it is in the stream.
    from: usize,
    len: usize,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    /// Inside the quotes of a JSON string.
    JsonString,
    /// A number in JSON.
    JsonNumber,
}

/// A part of the stream to replace.
struct Edit {
    from: usize,
    to: usize,
    text: String,
    /// Whether it needs the pieces, or is found in the text of the stream as well.
    joined: bool,
}

impl Lane {
    fn push(&mut self, stream: &str, range: Range<usize>, kind: Kind) {
        let Some(text) = stream.get(range.clone()).filter(|t| !t.is_empty()) else {
            return;
        };
        self.parts.push(Part {
            at: self.text.len(),
            from: range.start,
            len: text.len(),
            kind,
        });
        self.text.push_str(text);
    }

    /// The pieces that have something of `range`.
    fn touched(&self, range: &Range<usize>) -> &[Part] {
        let first = self.parts.partition_point(|p| p.at + p.len <= range.start);
        let last = self.parts.partition_point(|p| p.at < range.end);
        self.parts.get(first..last).unwrap_or_default()
    }

    /// Adds what is in `range` of `other`.
    fn push_from(&mut self, stream: &str, other: &Self, range: &Range<usize>, kind: Kind) {
        for part in other.touched(range) {
            let start = range.start.max(part.at) - part.at;
            let end = range.end.min(part.at + part.len) - part.at;
            self.push(stream, part.from + start..part.from + end, kind);
        }
    }

    /// Replaces `range`: its first piece by the name of the secret, the others by nothing.
    fn replace(&self, range: &Range<usize>, label: &str, edits: &mut Vec<Edit>) {
        for (i, part) in self.touched(range).iter().enumerate() {
            let name = format!("[secret:{label}]");
            let start = range.start.max(part.at) - part.at;
            let end = range.end.min(part.at + part.len) - part.at;
            let (start, end, text) = match part.kind {
                // Half a number is not JSON, so all of it goes.
                Kind::JsonNumber => (0, part.len, quoted(&name)),
                _ if i > 0 => (start, end, String::new()),
                Kind::JsonString => (start, end, quoted(&name).trim_matches('"').to_string()),
                Kind::Text => (start, end, name),
            };
            edits.push(Edit {
                from: part.from + start,
                to: part.from + end,
                text,
                joined: true,
            });
        }
    }
}

/// A string or number in JSON: where, and at which place as two hashes. The second does not
/// tell the items of a list apart.
struct Leaf {
    range: Range<usize>,
    place: [u64; 2],
    kind: Kind,
}

fn step(place: u64, next: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    (place, next).hash(&mut hasher);
    hasher.finish()
}

/// The strings and numbers of `json`; none when it is not JSON.
fn leaves(json: &str) -> Vec<Leaf> {
    /// A list or object around the current value.
    struct Level {
        place: [u64; 2],
        /// The position in a list.
        index: Option<usize>,
    }
    let mut out = Vec::new();
    if serde_json::from_str::<IgnoredAny>(json).is_err() {
        return out;
    }
    let bytes = json.as_bytes();
    let mut around: Vec<Level> = Vec::new();
    // The place of the next value.
    let mut place = [0; 2];
    let mut at = 0;
    while let Some(first) = bytes.get(at) {
        let start = at;
        at += 1;
        match first {
            b'"' => {
                while bytes.get(at).is_some_and(|b| *b != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                let range = start + 1..at;
                at += 1;
                let next = bytes[at.min(bytes.len())..]
                    .iter()
                    .find(|b| !b.is_ascii_whitespace());
                if next == Some(&b':') {
                    let key = &bytes[range];
                    let base = around.last().map_or(place, |level| level.place);
                    place = base.map(|p| step(p, key));
                } else {
                    out.push(Leaf {
                        range,
                        place,
                        kind: Kind::JsonString,
                    });
                }
            }
            b'-' | b'0'..=b'9' => {
                while bytes
                    .get(at)
                    .is_some_and(|b| matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
                {
                    at += 1;
                }
                out.push(Leaf {
                    range: start..at,
                    place,
                    kind: Kind::JsonNumber,
                });
            }
            b'{' => around.push(Level { place, index: None }),
            b'[' => {
                around.push(Level {
                    place,
                    index: Some(0),
                });
                place = [step(place[0], 0_usize), step(place[1], "*")];
            }
            b',' => {
                if let Some(Level {
                    place: base,
                    index: Some(index),
                }) = around.last_mut()
                {
                    *index += 1;
                    place = [step(base[0], *index), step(base[1], "*")];
                }
            }
            b'}' | b']' => {
                around.pop();
            }
            _ => {}
        }
    }
    out
}

/// The lanes of a stream of events.
#[derive(Default)]
struct Lanes {
    /// The data without any line breaks, and with those a reader puts in.
    data: Lane,
    lines: Lane,
    /// The data with a line break after every piece.
    apart: Lane,
    /// By the name of the event, of a field, or a place in JSON.
    named: BTreeMap<String, Lane>,
    fields: BTreeMap<String, Lane>,
    places: BTreeMap<(usize, u64), Lane>,
    values: Lane,
}

impl Lanes {
    /// Adds the event called `name` with the data lines `data`.
    fn event(&mut self, stream: &str, name: &str, data: &[Range<usize>], breaks: bool) {
        let mut whole = Lane::default();
        let named = self.named.entry(name.to_string()).or_default();
        for (i, line) in data.iter().enumerate() {
            if i > 0 {
                whole.text.push('\n');
            }
            whole.push(stream, line.clone(), Kind::Text);
            self.data.push(stream, line.clone(), Kind::Text);
            named.push(stream, line.clone(), Kind::Text);
            if breaks {
                if i > 0 {
                    self.lines.text.push('\n');
                }
                self.lines.push(stream, line.clone(), Kind::Text);
                self.apart.push(stream, line.clone(), Kind::Text);
                self.apart.text.push('\n');
            }
        }
        for leaf in leaves(&whole.text) {
            self.values
                .push_from(stream, &whole, &leaf.range, leaf.kind);
            for (i, place) in leaf.place.into_iter().enumerate() {
                if i == 0 || place != leaf.place[0] {
                    self.places.entry((i, place)).or_default().push_from(
                        stream,
                        &whole,
                        &leaf.range,
                        leaf.kind,
                    );
                }
            }
        }
    }

    fn all(&self) -> impl Iterator<Item = &Lane> {
        [&self.data, &self.lines, &self.apart, &self.values]
            .into_iter()
            .chain(self.named.values())
            .chain(self.fields.values())
            .chain(self.places.values())
    }

    /// Reads server-sent events. Also returns where the last complete one ends.
    fn of_events(stream: &str, breaks: bool) -> (Self, usize) {
        let mut lanes = Self::default();
        let bytes = stream.as_bytes();
        let mut data: Vec<Range<usize>> = Vec::new();
        let mut name = "";
        let mut complete = 0;
        let mut at = if stream.starts_with('\u{feff}') { 3 } else { 0 };
        while at < bytes.len() {
            let start = at;
            while bytes.get(at).is_some_and(|b| !matches!(b, b'\r' | b'\n')) {
                at += 1;
            }
            let line = &stream[start..at];
            let ended = at < bytes.len();
            at += if bytes[at..].starts_with(b"\r\n") {
                2
            } else {
                1
            };
            if line.is_empty() {
                if ended {
                    lanes.event(stream, name, &data, breaks);
                    data.clear();
                    name = "";
                    complete = at;
                }
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            let range = start + line.len() - value.len()..start + line.len();
            if field == "data" {
                data.push(range);
                continue;
            }
            if field == "event" {
                name = value;
            }
            lanes
                .fields
                .entry(field.to_string())
                .or_default()
                .push(stream, range, Kind::Text);
        }
        lanes.event(stream, name, &data, breaks);
        (lanes, complete)
    }
}

impl Redactor {
    /// Where `text` ends with the start of a secret, and the name of that secret.
    fn start_at_end(&self, text: &str) -> Option<(usize, &str)> {
        let bytes = text.as_bytes();
        let longest = self.rules.iter().map(|r| r.value.len()).max()?;
        let mut from = bytes.len().saturating_sub(longest * MAX_ESCAPED);
        while !text.is_char_boundary(from) {
            from += 1;
        }
        text[from..].char_indices().find_map(|(i, _)| {
            let at = from + i;
            self.rules
                .iter()
                .find(|rule| starts_at(bytes, at, &rule.value))
                .map(|rule| (at, rule.label.as_str()))
        })
    }

    /// The text of a stream of events without the secrets, also those it sent in pieces. `cut`
    /// says that the stream was still going on: it may have been stopped inside a secret.
    fn clean_events(&self, stream: &str, cut: bool) -> String {
        if self.rules.is_empty() {
            return stream.to_string();
        }
        let breaks = self.rules.iter().any(|r| r.value.contains(&b'\n'));
        let (mut lanes, complete) = Lanes::of_events(stream, breaks);
        let mut stream = stream;
        if cut && complete < stream.len() {
            // Half an event may end inside a secret, and is no event.
            stream = &stream[..complete];
            (lanes, _) = Lanes::of_events(stream, breaks);
        }
        self.clean_lanes(stream, &lanes, cut)
    }

    fn clean_lanes(&self, stream: &str, lanes: &Lanes, cut: bool) -> String {
        let mut edits: Vec<Edit> = Vec::new();
        for lane in lanes.all() {
            if lane.parts.len() > 1 {
                for span in self.spans(&lane.text) {
                    let range = span.start..span.end;
                    if lane.touched(&range).len() > 1 {
                        lane.replace(&range, span.label, &mut edits);
                    }
                }
            }
            if cut && let Some((at, label)) = self.start_at_end(&lane.text) {
                lane.replace(&(at..lane.text.len()), label, &mut edits);
            }
        }
        if edits.is_empty() {
            return self.clean_body(stream);
        }
        // A secret that shares characters with one of these would lose them and be missed.
        edits.extend(self.spans(stream).into_iter().map(|span| Edit {
            from: span.start,
            to: span.end,
            text: format!("[secret:{}]", span.label),
            joined: false,
        }));
        edits.sort_by_key(|e| e.from);
        let mut merged: Vec<Edit> = Vec::new();
        for edit in edits {
            match merged.last_mut() {
                Some(last) if edit.from < last.to => {
                    last.to = last.to.max(edit.to);
                    last.joined |= edit.joined;
                    // Quotes make up for the number they replace.
                    if last.text.is_empty() || edit.text.starts_with('"') {
                        last.text = edit.text;
                    }
                }
                _ => merged.push(edit),
            }
        }
        let mut out = String::with_capacity(stream.len());
        let mut done = 0;
        for edit in merged.iter().filter(|e| e.joined) {
            out.push_str(&stream[done..edit.from]);
            out.push_str(&edit.text);
            done = edit.to;
        }
        out.push_str(&stream[done..]);
        self.clean_body(&out)
    }

    /// The body of `response` without the secrets, also those a stream sent in pieces.
    #[must_use]
    pub fn clean_response(&self, response: &HttpResponse) -> String {
        self.clean_received(&response.body, response.stream.map(|s| s.end))
    }

    /// `body` without the secrets. `end` is how it ended when it was a stream.
    pub(crate) fn clean_received(&self, body: &str, end: Option<StreamEnd>) -> String {
        match end {
            Some(end) => self.clean_events(body, end != StreamEnd::Closed),
            None => self.clean_body(body),
        }
    }
}

/// Whether `text` ends inside a `value` that starts at `at`, in any spelling.
fn starts_at(text: &[u8], at: usize, value: &[u8]) -> bool {
    let mut end = at;
    let mut rest = value;
    let mut read = 0;
    while let Some(expected) = rest.first() {
        let Some(u) = unit(text, end) else {
            // The text is over first.
            return read >= MIN_START;
        };
        if rest.starts_with(u.bytes()) {
            end += u.len;
            rest = &rest[u.count..];
        } else if text[end] == *expected || (*expected == b' ' && text[end] == b'+') {
            end += 1;
            rest = &rest[1..];
        } else {
            // It may be over inside an escape.
            return read >= MIN_START
                && matches!(text[end], b'%' | b'\\')
                && text.len() - end < MAX_ESCAPED
                && text[end + 1..]
                    .iter()
                    .all(|b| b.is_ascii_hexdigit() || matches!(b, b'%' | b'\\' | b'u'));
        }
        read += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const SECRET: &str = "fixture/value\"0123456789";

    fn redactor() -> Redactor {
        Redactor::new(&[
            (String::from("key"), String::from(SECRET)),
            (String::from("pin"), String::from("482915")),
            (String::from("pem"), String::from("first line\nsecond line")),
        ])
    }

    fn events(all: &[&str]) -> String {
        all.iter().map(|e| format!("{e}\n\n")).collect()
    }

    /// What a reader gets who puts the data back together, in every way the lanes do.
    fn readable(text: &str) -> String {
        let mut out = String::new();
        let (lanes, _) = Lanes::of_events(text, true);
        for lane in lanes.all() {
            out.push_str(&lane.text);
            out.push('\u{0}');
        }
        out
    }

    #[test]
    fn a_secret_in_two_or_more_events_is_hidden() {
        let r = redactor();
        for (stream, expected) in [
            (
                events(&["data: a fixture/va", "data: lue\"0123456789 b"]),
                events(&["data: a [secret:key]", "data:  b"]),
            ),
            (
                events(&["data: fix", "data: ture/value\"0123", "data:456789"]),
                events(&["data: [secret:key]", "data: ", "data:"]),
            ),
            // In two lines of one event.
            (
                String::from("data: fixture/va\r\ndata: lue\"0123456789\r\n\r\n"),
                String::from("data: [secret:key]\r\ndata: \r\n\r\n"),
            ),
            (
                events(&["data: first line", "data: second line"]),
                events(&["data: [secret:pem]", "data: "]),
            ),
            (
                events(&["data: first line\ndata: second line"]),
                events(&["data: [secret:pem]\ndata: "]),
            ),
            // In the ids, names, comments and unknown fields.
            (
                events(&["id: 482\ndata: 1", "id: 915\ndata: 2"]),
                events(&["id: [secret:pin]\ndata: 1", "id: \ndata: 2"]),
            ),
            (
                events(&["event: 482\ndata: 1", "event: 915\ndata: 2"]),
                events(&["event: [secret:pin]\ndata: 1", "event: \ndata: 2"]),
            ),
            (
                events(&[": 482", ": 915"]),
                events(&[": [secret:pin]", ": "]),
            ),
            (
                events(&["x: 482", "x: 915"]),
                events(&["x: [secret:pin]", "x: "]),
            ),
            // With events of another name in between. A number in JSON becomes a string.
            (
                events(&[
                    "event: a\ndata: 482",
                    "event: b\ndata: zz",
                    "event: a\ndata: 915",
                ]),
                events(&[
                    "event: a\ndata: \"[secret:pin]\"",
                    "event: b\ndata: zz",
                    "event: a\ndata: \"[secret:pin]\"",
                ]),
            ),
            // Escaped, with the cut inside the escape.
            (
                events(&["data: fixture%2", "data: Fvalue%220123456789"]),
                events(&["data: [secret:key]", "data: "]),
            ),
            // One that ends the stream without a blank line.
            (
                String::from("data: 482\n\ndata: 915"),
                String::from("data: \"[secret:pin]\"\n\ndata: \"[secret:pin]\""),
            ),
        ] {
            assert_eq!(r.clean_events(&stream, false), expected, "{stream}");
        }
    }

    #[test]
    fn a_secret_in_the_values_of_json_events_is_hidden() {
        let r = redactor();
        let clean = |all: &[&str]| -> Vec<Value> {
            let text = r.clean_events(&events(all), false);
            assert!(!r.finds(&readable(&text)), "{text}");
            let events = apicraft_http::parse_events(&text);
            assert_eq!(events.len(), all.len());
            events
                .iter()
                .map(|e| serde_json::from_str(&e.data).unwrap_or_default())
                .collect()
        };
        let got = clean(&[
            r#"data: {"id":1,"choices":[{"delta":{"content":"fixture\/va"}}]}"#,
            r#"data: {"id":1,"choices":[{"delta":{"content":"lue\u0022012345"}}]}"#,
            r#"data: {"id":1,"choices":[{"delta":{"content":"6789 end"}}]}"#,
        ]);
        let content = |v: &Value| v["choices"][0]["delta"]["content"].clone();
        assert_eq!(content(&got[0]), "[secret:key]");
        assert_eq!(content(&got[1]), "");
        assert_eq!(content(&got[2]), " end");

        // Numbers, and values whose place in a list changes.
        let got = clean(&[r#"data: {"n":48}"#, r#"data: {"n":2915}"#]);
        assert_eq!(got[0]["n"], "[secret:pin]");
        let got = clean(&[r#"data: ["482"]"#, r#"data: ["x", "915"]"#]);
        assert!(got.iter().all(|v| !v.is_null()));
        let got = clean(&[r#"data: {"a":"482"}"#, r#"data: {"b":"915"}"#]);
        assert_eq!(
            (&got[0]["a"], &got[1]["b"]),
            (&"[secret:pin]".into(), &"".into())
        );
        // Another value of each event stands in between.
        let got = clean(&[
            r#"data: {"list":[{"k":"m","t":"482"}]}"#,
            r#"data: {"list":[{"k":"m"},{"k":"m","t":"915"}]}"#,
        ]);
        assert_eq!(got[0]["list"][0]["t"], "[secret:pin]");
    }

    #[test]
    fn overlapping_secrets_go_together() {
        let r = Redactor::new(&[
            (String::from("a"), String::from("abcdefgh")),
            (String::from("b"), String::from("efghijkl")),
        ]);
        let text = r.clean_events("data: abcd\n\ndata: efghijkl!\n\n", false);
        assert_eq!(text, "data: [secret:a]\n\ndata: [secret:b]!\n\n");
        assert!(!text.contains("ijkl"));
    }

    #[test]
    fn a_stream_that_was_cut_off_does_not_end_inside_a_secret() {
        let r = redactor();
        for (stream, expected) in [
            // The rest of the event is missing.
            ("data: 1\n\ndata: fixture", "data: 1\n\n"),
            ("data: 1\n\ndata: fixture\n", "data: 1\n\n"),
            ("data: fixture/val\n\n", "data: [secret:key]\n\n"),
            ("data: fixture%2\n\n", "data: [secret:key]\n\n"),
            (
                "data: fixt\n\ndata: ure\n\n",
                "data: [secret:key]\n\ndata: \n\n",
            ),
            (
                "data: {\"t\":\"482\"}\n\n",
                "data: {\"t\":\"[secret:pin]\"}\n\n",
            ),
            ("data: fi\n\n", "data: fi\n\n"),
            ("data: fixture!\n\n", "data: fixture!\n\n"),
        ] {
            assert_eq!(r.clean_events(stream, true), expected, "{stream}");
        }
        // One that is over has no more to come.
        assert_eq!(r.clean_events("data: fixt\n\n", false), "data: fixt\n\n");
    }

    #[test]
    fn what_is_no_secret_stays_as_it_was() {
        let r = redactor();
        let stream = "\u{feff}: hi\r\nretry: 10\r\ndata: {\"b\": 1, \"a\": [\"é\"]}\r\rdata\n\n";
        assert_eq!(r.clean_events(stream, false), stream);
        assert_eq!(r.clean_events(stream, true), stream);
        assert_eq!(r.clean_events("", true), "");
    }

    #[test]
    fn a_large_stream_is_searched_in_time() {
        // Every way to make the work grow with the square of the size: long keys around many
        // values, many places, and pieces of one character.
        let r = redactor();
        let key = "k".repeat(200_000);
        let nested = format!("data: {{\"{key}\":[{}1]}}\n\n", "1,".repeat(200_000));
        let places: String = (0..20_000)
            .map(|n| format!("data: {{\"{n}\":\"4\"}}\n\n"))
            .collect();
        let started = std::time::Instant::now();
        for stream in [nested, places, "data: 4\n\n".repeat(50_000)] {
            assert_eq!(r.clean_events(&stream, true).len(), stream.len());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }
}
