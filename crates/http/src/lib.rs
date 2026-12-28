//! HTTP execution for APICraft: turning a `.bru` request into bytes on the wire (HTTP/1.1
//! through `ureq`, HTTP/2 through `h2`, WebSockets through `tungstenite`, TLS through `rustls`), and checking `assert` rules against the response.

mod assert;
mod cookies;
mod encode;
mod http2;
#[cfg(test)]
mod http2_tests;
mod oauth;
mod prepare;
mod socket;
#[cfg(test)]
mod socket_tests;
mod sse;
mod stream;
#[cfg(test)]
mod stream_tests;
mod tls;
mod transport;
mod wire;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use assert::{
    AssertionOutcome, ResponseView, evaluate_assertion, evaluate_assertions, json_path,
    resolve_response_value,
};
pub use cookies::{Cookie, CookieJar, CookieOrigin, request_host, set_cookie_pair, unix_now};
pub use encode::{base64_encode, percent_decode, percent_encode};
pub use oauth::{
    LoopbackUrl, TokenGrant, base64_url, basic_client, code_challenge, error_text, form, sha256,
    target_parts, tokens_in, with_query,
};
pub use prepare::{PreparedRequest, SocketPlan, prepare};
pub use sse::{EventParser, ServerEvent, is_event_stream, parse_events};
pub use stream::{
    MAX_STREAM_BYTES, MAX_STREAM_COUNT, SocketClose, SocketMessage, StreamEnd, StreamInfo,
    StreamKind, StreamLimits, StreamNews,
};
pub use transport::{HttpTransport, SendHooks, TransportOptions, UreqTransport};

/// Kept for callers that used the name of the first transport.
pub type StdHttpTransport = UreqTransport;

#[derive(Debug)]
pub enum HttpError {
    InvalidUrl(String),
    UnsupportedScheme(String),
    Io(std::io::Error),
    InvalidResponse(String),
    Timeout(String),
    Tls(String),
    BodyFile {
        path: String,
        source: std::io::Error,
    },
    /// A redirect the caller's [`SendHooks`] did not allow, and why.
    Refused(String),
    /// The caller set the cancel flag of its [`SendHooks`].
    Cancelled,
    Other(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::UnsupportedScheme(s) => write!(f, "unsupported URL scheme '{s}'"),
            Self::Io(e) => write!(f, "network I/O error: {e}"),
            Self::InvalidResponse(msg) => write!(f, "invalid HTTP response: {msg}"),
            Self::Timeout(what) => write!(f, "request timed out ({what})"),
            Self::Tls(msg) => write!(f, "TLS error: {msg}"),
            Self::BodyFile { path, source } => {
                write!(f, "cannot read body file '{path}': {source}")
            }
            Self::Refused(why) => write!(f, "redirect refused: {why}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for HttpError {}

/// A response as APICraft keeps it: status, headers, the body as text, and timings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub http_version: String,
    pub headers: Vec<(String, String)>,
    /// The body decoded as UTF-8 (invalid sequences replaced).
    pub body: String,
    /// Size of the body in bytes, after content decoding.
    pub body_bytes: usize,
    pub duration_ms: u128,
    /// The URL that answered, after redirects.
    pub final_url: String,
    /// Set when the response was a stream: server-sent events, or an open WebSocket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamInfo>,
    /// How the server closed the WebSocket, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<SocketClose>,
}

impl HttpResponse {
    /// The first header named `name` (case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body parsed as JSON, if it is JSON.
    #[must_use]
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_str(&self.body).ok()
    }

    /// The body pretty-printed when it is JSON, else as received.
    #[must_use]
    pub fn pretty_body(&self) -> String {
        self.json()
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .unwrap_or_else(|| self.body.clone())
    }

    /// The protocol the response came over, as people write it: `HTTP/1.1`, `HTTP/2`.
    #[must_use]
    pub fn protocol(&self) -> &str {
        self.http_version
            .strip_suffix(".0")
            .filter(|v| *v == "HTTP/2")
            .unwrap_or(&self.http_version)
    }

    /// Whether the status is 2xx.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}
