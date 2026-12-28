//! Responses that go on: how long they may, and how they ended.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ServerEvent;

/// The most of a stream that is kept.
pub const MAX_STREAM_BYTES: u64 = 16 * 1024 * 1024;
/// The most events or messages of a stream that are kept.
pub const MAX_STREAM_COUNT: usize = 10_000;

/// When a stream is stopped, if it does not end before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLimits {
    /// From the server's answer on. None for as long as a request may take.
    pub time: Option<Duration>,
    pub bytes: u64,
    pub count: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            time: None,
            bytes: MAX_STREAM_BYTES,
            count: MAX_STREAM_COUNT,
        }
    }
}

/// Why a stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEnd {
    /// The server ended it.
    Closed,
    /// The connection broke.
    Broken,
    Cancelled,
    TimeLimit,
    SizeLimit,
    CountLimit,
}

impl StreamEnd {
    /// The reason in words.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Closed => "ended by the server",
            Self::Broken => "the connection broke",
            Self::Cancelled => "cancelled",
            Self::TimeLimit => "stopped at the time limit",
            Self::SizeLimit => "stopped at the size limit",
            Self::CountLimit => "stopped at the event limit",
        }
    }
}

/// What a stream is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    /// Server-sent events. The body is their text.
    #[default]
    Events,
    /// Messages of a WebSocket. The body is a JSON array of those received.
    Messages,
}

impl StreamKind {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Events => "events",
            Self::Messages => "messages",
        }
    }
}

/// What a response that was a stream came to. What it sent is in the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    #[serde(default)]
    pub kind: StreamKind,
    /// How many events or messages arrived.
    pub count: usize,
    pub end: StreamEnd,
}

impl StreamInfo {
    /// Why it ended, in words.
    #[must_use]
    pub fn end_text(&self) -> &'static str {
        match (self.kind, self.end) {
            (StreamKind::Messages, StreamEnd::CountLimit) => "stopped at the message limit",
            (StreamKind::Messages, StreamEnd::Cancelled) => "disconnected",
            (StreamKind::Messages, StreamEnd::Closed) => "closed by the server",
            (_, end) => end.text(),
        }
    }
}

/// How the server of a WebSocket said goodbye.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketClose {
    /// 1005 when it gave none.
    pub code: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// One message on a WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketMessage {
    /// Whether it went to the server, rather than came from it.
    pub sent: bool,
    pub text: String,
    /// Milliseconds after the request started.
    pub at_ms: u64,
}

/// News of a stream while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamNews {
    /// The server answered with a stream.
    Opened {
        status: u16,
        reason: String,
        protocol: String,
    },
    Event(ServerEvent),
    Message(SocketMessage),
    /// A message was not sent, and why.
    NotSent(String),
}
