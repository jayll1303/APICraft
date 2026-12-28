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

/// What a response that was a stream came to. What it sent is in the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    /// How many events arrived.
    pub count: usize,
    pub end: StreamEnd,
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
}
