//! Secrets that a stream sends in pieces.
//!
//! A server can end one event in the middle of a secret and go on in the next, so that neither
//! has the secret. The pieces that a reader would put together again are therefore joined and
//! searched as one text: the data of all events and of the events of one name, their ids, names
//! and comments, and, where the data is JSON, the values at one place of it from event to event. The messages of a
//! WebSocket are searched in the same way, together with the reason the server closed it for.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use apicraft_http::{HttpResponse, StreamEnd, StreamInfo, StreamKind};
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

/// The items of the JSON array `list`; none when it is no array.
fn items(list: &str) -> Option<Vec<Range<usize>>> {
    if !list.starts_with('[') || serde_json::from_str::<IgnoredAny>(list).is_err() {
        return None;
    }
    let bytes = list.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0_usize;
    let mut start = 1;
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        match byte {
            b'"' => {
                at += 1;
                while bytes.get(at).is_some_and(|b| *b != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            _ => {}
        }
        if (*byte == b',' && depth == 1) || (*byte == b']' && depth == 0) {
            let item = &list[start..at];
            let from = start + item.len() - item.trim_start().len();
            let item = item.trim();
            if !item.is_empty() {
                out.push(from..from + item.len());
            }
            start = at + 1;
        }
        at += 1;
    }
    Some(out)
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
        self.leaves(stream, &whole);
    }

    /// Adds the values of the JSON `whole`.
    fn leaves(&mut self, stream: &str, whole: &Lane) {
        for leaf in leaves(&whole.text) {
            self.values.push_from(stream, whole, &leaf.range, leaf.kind);
            for (i, place) in leaf.place.into_iter().enumerate() {
                if i == 0 || place != leaf.place[0] {
                    self.places.entry((i, place)).or_default().push_from(
                        stream,
                        whole,
                        &leaf.range,
                        leaf.kind,
                    );
                }
            }
        }
    }

    /// Reads the messages of a WebSocket, an array of JSON values and of texts.
    fn of_messages(stream: &str, breaks: bool) -> Option<Self> {
        let mut lanes = Self::default();
        for item in items(stream)? {
            let (range, kind) = match stream.as_bytes().get(item.start) {
                Some(b'"') => (item.start + 1..item.end - 1, Kind::JsonString),
                Some(b'-' | b'0'..=b'9') => (item.clone(), Kind::JsonNumber),
                _ => (item.clone(), Kind::Text),
            };
            lanes.data.push(stream, range.clone(), kind);
            if breaks {
                lanes.apart.push(stream, range.clone(), kind);
                lanes.apart.text.push('\n');
            }
            // The plain texts, also with JSON messages in between.
            if kind != Kind::Text {
                let texts = lanes.named.entry(String::new()).or_default();
                texts.push(stream, range, kind);
            }
            let mut whole = Lane::default();
            whole.push(stream, item, Kind::Text);
            lanes.leaves(stream, &whole);
        }
        Some(lanes)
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

    /// Like [`Self::clean_events`], for the messages of a WebSocket.
    fn clean_messages(&self, stream: &str, cut: bool) -> String {
        if self.rules.is_empty() {
            return stream.to_string();
        }
        let breaks = self.rules.iter().any(|r| r.value.contains(&b'\n'));
        match Lanes::of_messages(stream, breaks) {
            Some(lanes) => self.clean_lanes(stream, &lanes, cut),
            None => self.clean_body(stream),
        }
    }

    /// Takes the secrets out of the body of `response` and out of the reason its WebSocket was
    /// closed for, also those a stream sent in pieces.
    pub fn clean_response(&self, response: &mut HttpResponse) {
        let reason = match (&mut response.close, response.stream) {
            (Some(close), Some(_)) if !close.reason.is_empty() => &mut close.reason,
            _ => {
                response.body = self.clean_received(&response.body, response.stream);
                return;
            }
        };
        // The last piece of a secret may stand there, so it is read as one more message.
        let quoted_reason = quoted(reason);
        let all = match response.body.strip_suffix("\n]") {
            Some(messages) => format!("{messages},\n{quoted_reason}\n]"),
            None => format!("[\n{quoted_reason}\n]"),
        };
        let clean = self.clean_messages(&all, false);
        let split = clean
            .strip_suffix("\n]")
            .and_then(|rest| rest.rsplit_once('\n'))
            .and_then(|(messages, last)| Some((messages, serde_json::from_str(last).ok()?)));
        if let Some((messages, last)) = split {
            *reason = last;
            response.body = match messages.strip_suffix(',') {
                Some(messages) => format!("{messages}\n]"),
                None => String::from("[]"),
            };
        } else {
            *reason = String::from("[hidden]");
            response.body = self.clean_messages(&response.body, true);
        }
    }

    /// `body` without the secrets. `stream` is what it came to when it was a stream.
    pub(crate) fn clean_received(&self, body: &str, stream: Option<StreamInfo>) -> String {
        match stream {
            Some(StreamInfo { kind, end, .. }) => {
                let cut = end != StreamEnd::Closed;
                match kind {
                    StreamKind::Events => self.clean_events(body, cut),
                    StreamKind::Messages => self.clean_messages(body, cut),
                }
            }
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
    fn a_secret_in_two_or_more_messages_is_hidden() {
        let r = redactor();
        for (stream, expected) in [
            (
                r#"["a fixture/va", "lue\"0123456789 b"]"#,
                r#"["a [secret:key]", " b"]"#,
            ),
            // With JSON in between, and cut inside an escape.
            (
                r#"["fixture%2", {"a": [1, "]"]}, "Fvalue%220123456789"]"#,
                r#"["[secret:key]", {"a": [1, "]"]}, ""]"#,
            ),
            (
                "[\n\"first line\",\n\"second line\"\n]",
                "[\n\"[secret:pem]\",\n\"\"\n]",
            ),
            ("[482, 915]", r#"["[secret:pin]", "[secret:pin]"]"#),
            (
                r#"[{"t": "482", "n": 1}, {"n": 2, "t": "915"}]"#,
                r#"[{"t": "[secret:pin]", "n": 1}, {"n": 2, "t": ""}]"#,
            ),
            // Half a JSON text is a string.
            (
                r#"["{\"t\":\"482", "915\"}"]"#,
                r#"["{\"t\":\"[secret:pin]", "\"}"]"#,
            ),
            (r#"["48", {"t": "2915"}]"#, r#"["[secret:pin]", {"t": ""}]"#),
        ] {
            let clean = r.clean_messages(stream, false);
            assert_eq!(clean, expected);
            assert!(serde_json::from_str::<Value>(&clean).is_ok());
        }
        assert_eq!(
            r.clean_messages(r#"["x", "fixt"]"#, false),
            r#"["x", "fixt"]"#
        );
        assert_eq!(
            r.clean_messages(r#"["x", "fixt"]"#, true),
            r#"["x", "[secret:key]"]"#
        );
        for same in [
            "[]",
            "[\n{\"a\": [[\"\\\\\"], {}]},\n\"\",\ntrue\n]",
            "no array",
            "",
        ] {
            assert_eq!(r.clean_messages(same, true), same);
        }
    }

    #[test]
    fn a_secret_that_ends_in_the_reason_for_closing_is_hidden() {
        let r = redactor();
        let clean = |body: &str, reason: &str| {
            let mut response = HttpResponse {
                body: body.to_string(),
                stream: Some(StreamInfo {
                    kind: StreamKind::Messages,
                    count: 1,
                    end: StreamEnd::Closed,
                }),
                close: Some(apicraft_http::SocketClose {
                    code: 1000,
                    reason: reason.to_string(),
                }),
                ..HttpResponse::default()
            };
            r.clean_response(&mut response);
            let reason = response.close.map(|c| c.reason).unwrap_or_default();
            (response.body, reason)
        };
        let expect = |body: &str, reason: &str| (body.to_string(), reason.to_string());
        for (body, reason, expected) in [
            (
                "[\n1,\n\"fixture/va\"\n]",
                "lue\"0123456789 bye",
                expect("[\n1,\n\"[secret:key]\"\n]", " bye"),
            ),
            ("[]", "482915", expect("[]", "[secret:pin]")),
            ("[\n1\n]", "a \"b\"\n,", expect("[\n1\n]", "a \"b\"\n,")),
            ("[\n1\n]", "", expect("[\n1\n]", "")),
        ] {
            assert_eq!(clean(body, reason), expected);
        }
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
        for list in [
            format!("[{}\"4\"]", "\"4\",".repeat(50_000)),
            format!(
                "[{}{{}}]",
                format!("{{\"{}\":4}},", &key[..100]).repeat(20_000)
            ),
        ] {
            assert_eq!(r.clean_messages(&list, true).len(), list.len());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }
}
