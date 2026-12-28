//! Server-sent events: reading a `text/event-stream` body as it arrives, by the rules of the HTML
//! standard.

use serde::{Deserialize, Serialize};

/// One event of a stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEvent {
    /// The `event` field; none for an ordinary message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// The `id` field, when this event has one of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The `data` lines, joined by line breaks.
    pub data: String,
    /// When it arrived, in milliseconds after the request was sent.
    #[serde(default)]
    pub at_ms: u64,
}

/// Whether a `Content-Type` value announces server-sent events.
#[must_use]
pub fn is_event_stream(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// Takes a stream apart, however it is cut into chunks.
#[derive(Debug, Default)]
pub struct EventParser {
    line: Vec<u8>,
    /// The last line ended with a carriage return, so a line feed now belongs to it.
    after_cr: bool,
    past_first_line: bool,
    event: ServerEvent,
    has_data: bool,
}

impl EventParser {
    /// Reads one byte. Returns the event it completes.
    pub fn push(&mut self, byte: u8) -> Option<ServerEvent> {
        let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
        match byte {
            b'\n' if after_cr => None,
            b'\n' | b'\r' => {
                let line = std::mem::take(&mut self.line);
                let bare = if std::mem::replace(&mut self.past_first_line, true) {
                    line.as_slice()
                } else {
                    line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&line)
                };
                self.end_line(&String::from_utf8_lossy(bare))
            }
            _ => {
                self.line.push(byte);
                None
            }
        }
    }

    fn end_line(&mut self, line: &str) -> Option<ServerEvent> {
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            return std::mem::take(&mut self.has_data).then_some(event);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                if std::mem::replace(&mut self.has_data, true) {
                    self.event.data.push('\n');
                }
                self.event.data.push_str(value);
            }
            "event" => self.event.event = (!value.is_empty()).then(|| value.to_string()),
            "id" if !value.contains('\0') => self.event.id = Some(value.to_string()),
            // Comments, `retry`, and fields that do not exist.
            _ => {}
        }
        None
    }
}

/// The complete events of `text`.
#[must_use]
pub fn parse_events(text: &str) -> Vec<ServerEvent> {
    let mut parser = EventParser::default();
    text.bytes().filter_map(|b| parser.push(b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields_line_ends_and_comments() {
        let text = "\u{feff}data: a\r\ndata:b\r\n\r\n: ping\n\nevent: add\rid: 7\rdata:  x\r\r\
                    id: 8\n\nretry: 5\ndata\n\ndata: é\n\ndata: unfinished\n";
        let events = parse_events(text);
        let seen: Vec<(Option<&str>, Option<&str>, &str)> = events
            .iter()
            .map(|e| (e.event.as_deref(), e.id.as_deref(), e.data.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (None, None, "a\nb"),
                (Some("add"), Some("7"), " x"),
                (None, None, ""),
                (None, None, "é"),
            ]
        );
    }

    #[test]
    fn knows_the_content_type() {
        assert!(is_event_stream("Text/Event-Stream; charset=utf-8"));
        assert!(!is_event_stream("text/event-streams"));
        assert!(!is_event_stream("application/json"));
    }
}
