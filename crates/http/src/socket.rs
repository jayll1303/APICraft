//! WebSockets: the HTTP/1.1 request that opens one, and the messages after it. `ureq` opens the
//! connection (name lookup, proxies, TCP, TLS), `tungstenite` packs and unpacks the messages.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use tungstenite::handshake::client::generate_key;
use tungstenite::handshake::derive_accept_key;
use tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tungstenite::{Error as SocketError, Message, WebSocket};
use ureq::unversioned::transport::time::Instant as WireInstant;
use ureq::unversioned::transport::{
    ConnectionDetails, Connector, NextTimeout, Transport, TransportAdapter,
};
use ureq::{Agent, http};

use crate::cookies::CookieOrigin;
use crate::prepare::{PreparedRequest, SocketPlan};
use crate::stream::{SocketClose, SocketMessage, StreamEnd, StreamInfo, StreamKind, StreamNews};
use crate::transport::{USER_AGENT, map_error, read_error};
use crate::wire::Wire;
use crate::{HttpError, HttpResponse, SendHooks};

/// How long the connection waits for the server before it looks at what else there is to do.
const STEP: Duration = Duration::from_millis(50);
/// How long a server may refuse to take a message.
const WRITE_TIME: Duration = Duration::from_secs(10);
/// How long the other side gets to say goodbye.
const CLOSE_TIME: Duration = Duration::from_millis(500);
/// The largest head of an answer.
const MAX_HEAD: usize = 64 * 1024;

/// Headers of the opening request that are not the user's to set: they say what kind of request
/// it is, and which extensions of the protocol we speak (none).
const OWN_HEADERS: [&str; 8] = [
    "connection",
    "upgrade",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-extensions",
    "content-length",
    "transfer-encoding",
    "host",
];

/// An open connection that nothing was sent on. It comes out of `ureq` as an error, because
/// `ureq` would send a request of its own.
struct Connected(Box<dyn Transport>);

impl fmt::Debug for Connected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Connected")
    }
}

impl fmt::Display for Connected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("connected")
    }
}

impl std::error::Error for Connected {}

/// The last step of a connection: takes it out of `ureq`.
#[derive(Debug)]
pub(crate) struct HandOver {
    /// Whether there is a proxy. The connection to it takes the same steps, without a proxy in
    /// its settings, and stays in `ureq`, which asks for the tunnel to the server on it.
    pub(crate) proxied: bool,
}

impl<In: Transport> Connector<In> for HandOver {
    type Out = In;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<In>, ureq::Error> {
        match chained {
            to_proxy if self.proxied && details.config.proxy().is_none() => Ok(to_proxy),
            Some(transport) => Err(ureq::Error::Other(Box::new(Connected(Box::new(transport))))),
            None => Ok(None),
        }
    }
}

/// A connection whose reads wait one [`STEP`] at most, unless told otherwise.
struct Pipe {
    inner: TransportAdapter,
    wait: Duration,
}

fn within(after: Duration) -> NextTimeout {
    NextTimeout {
        after: after.into(),
        reason: ureq::Timeout::Global,
        ..NextTimeout::default()
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.set_timeout(within(self.wait));
        self.inner
            .read(buf)
            .map_err(|e| match e.downcast::<ureq::Error>() {
                Ok(ureq::Error::Timeout(_)) => io::ErrorKind::WouldBlock.into(),
                Ok(ureq::Error::Io(e)) => e,
                Ok(other) => io::Error::other(other),
                Err(e) => e,
            })
    }
}

impl Write for Pipe {
    // A message that went out in part cannot be sent again, so running out of time is final here.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.set_timeout(within(WRITE_TIME));
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reads that wait as long as the request may take.
struct Patient<'a> {
    pipe: &'a mut Pipe,
    wire: &'a Wire,
}

impl Read for Patient<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.pipe.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if self.wire.left().is_zero() {
                        let late = HttpError::Timeout(String::from("global"));
                        return Err(io::Error::other(late));
                    }
                }
                other => return other,
            }
        }
    }
}

/// The address `ureq` connects to for a WebSocket address.
fn http_url(url: &str) -> Result<http::Uri, HttpError> {
    let http = match url.split_once("://") {
        Some(("ws", rest)) => format!("http://{rest}"),
        Some(("wss", rest)) => format!("https://{rest}"),
        _ => url.to_string(),
    };
    http.parse()
        .map_err(|e| HttpError::InvalidUrl(format!("{url}: {e}")))
}

/// Opens a connection to the server of `uri`, without sending anything on it.
fn connect(agent: &Agent, uri: &http::Uri, wire: &Wire) -> Result<Pipe, HttpError> {
    let left = wire.left();
    if left.is_zero() {
        return Err(HttpError::Timeout(String::from("global")));
    }
    let request = http::Request::get(uri.clone())
        .body(())
        .map_err(|e| HttpError::InvalidUrl(e.to_string()))?;
    let request = agent
        .configure_request(request)
        .timeout_resolve(Some(left))
        .timeout_connect(Some(left))
        .build();
    let transport = match agent.run(request) {
        Err(ureq::Error::Other(why)) => match why.downcast::<Connected>() {
            Ok(connected) => connected.0,
            Err(why) => return Err(map_error(ureq::Error::Other(why))),
        },
        Err(e) => return Err(map_error(e)),
        Ok(_) => return Err(HttpError::Other(String::from("no connection"))),
    };
    Ok(Pipe {
        inner: TransportAdapter::new(transport, Arc::new(WireInstant::now)),
        wait: STEP,
    })
}

/// The head of the request that opens the socket.
fn opening(
    request: &PreparedRequest,
    uri: &http::Uri,
    cookies: Option<&str>,
    key: &str,
) -> Result<Vec<u8>, HttpError> {
    let mut headers = http::HeaderMap::new();
    let bad = |name: &str| HttpError::Other(format!("the header '{name}' cannot be sent"));
    for (name, value) in request
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .chain(cookies.map(|c| ("cookie", c)))
    {
        let parsed: http::HeaderName = name.parse().map_err(|_| bad(name))?;
        headers.append(parsed, value.parse().map_err(|_| bad(name))?);
    }
    let host = match headers.get("host") {
        Some(host) => host.as_bytes().to_vec(),
        None => {
            let host = uri.host().unwrap_or_default();
            let usual = if uri.scheme_str() == Some("https") {
                443
            } else {
                80
            };
            match uri.port_u16().filter(|p| *p != usual) {
                Some(port) => format!("{host}:{port}").into_bytes(),
                None => host.as_bytes().to_vec(),
            }
        }
    };
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut out = format!("GET {slash}{path} HTTP/1.1\r\nHost: ").into_bytes();
    out.extend_from_slice(&host);
    out.extend_from_slice(
        format!(
            "\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {key}\r\n"
        )
        .as_bytes(),
    );
    if !headers.contains_key("user-agent") {
        out.extend_from_slice(format!("User-Agent: {USER_AGENT}\r\n").as_bytes());
    }
    for (name, value) in &headers {
        if OWN_HEADERS.contains(&name.as_str()) {
            continue;
        }
        out.extend_from_slice(name.as_str().as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    Ok(out)
}

/// Reads the head of the answer. Also returns what arrived after it.
fn read_head(pipe: &mut Patient<'_>) -> Result<(HttpResponse, Vec<u8>), HttpError> {
    let invalid = |e: httparse::Error| HttpError::InvalidResponse(e.to_string());
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 4096];
    loop {
        let mut headers = [httparse::EMPTY_HEADER; 128];
        let mut head = httparse::Response::new(&mut headers);
        if let httparse::Status::Complete(end) = head.parse(&bytes).map_err(invalid)? {
            let status = head.code.unwrap_or_default();
            // An interim answer; the real one follows.
            if (100..200).contains(&status) && status != 101 {
                bytes.drain(..end);
                continue;
            }
            let response = HttpResponse {
                status,
                reason: head.reason.unwrap_or_default().to_string(),
                http_version: format!("HTTP/1.{}", head.version.unwrap_or(1)),
                headers: head
                    .headers
                    .iter()
                    .map(|h| {
                        let value = String::from_utf8_lossy(h.value).into_owned();
                        (h.name.to_ascii_lowercase(), value)
                    })
                    .collect(),
                ..HttpResponse::default()
            };
            return Ok((response, bytes.split_off(end)));
        }
        if bytes.len() >= MAX_HEAD {
            return Err(HttpError::InvalidResponse(String::from(
                "the headers of the answer are too large",
            )));
        }
        match pipe.read(&mut chunk).map_err(read_error)? {
            0 => {
                return Err(HttpError::InvalidResponse(String::from(
                    "the server closed the connection without an answer",
                )));
            }
            read => bytes.extend_from_slice(&chunk[..read]),
        }
    }
}

/// Whether the comma-separated header `name` has `token`.
fn has_token(response: &HttpResponse, name: &str, token: &str) -> bool {
    response
        .headers
        .iter()
        .filter(|(k, _)| k == name)
        .flat_map(|(_, v)| v.split(','))
        .any(|v| v.trim().eq_ignore_ascii_case(token))
}

/// Why an answer with status 101 opens no WebSocket we can speak on.
fn refusal(response: &HttpResponse, request: &PreparedRequest, key: &str) -> Option<&'static str> {
    if !has_token(response, "upgrade", "websocket") || !has_token(response, "connection", "upgrade")
    {
        return Some("the server switched to something other than a WebSocket");
    }
    if response.header("sec-websocket-accept").map(str::trim)
        != Some(derive_accept_key(key.as_bytes()).as_str())
    {
        return Some("the server's Sec-WebSocket-Accept header is wrong");
    }
    if response.header("sec-websocket-extensions").is_some() {
        return Some("the server uses a WebSocket extension that was not offered");
    }
    let chosen = response.header("sec-websocket-protocol")?.trim();
    let offered = request
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-protocol"))
        .flat_map(|(_, v)| v.split(','))
        .any(|v| v.trim() == chosen);
    (!offered).then_some("the server chose a subprotocol that was not offered")
}

/// The body of an answer that did not open a socket.
fn read_body(
    response: &HttpResponse,
    rest: Vec<u8>,
    pipe: Patient<'_>,
    limit: u64,
) -> Result<Vec<u8>, HttpError> {
    let mut input = BufReader::new(io::Cursor::new(rest).chain(pipe));
    let mut body = Vec::new();
    let cut = || HttpError::InvalidResponse(String::from("the body of the answer is incomplete"));
    let too_large = || map_error(ureq::Error::BodyExceedsLimit(limit));
    let read_exactly = |input: &mut dyn Read, body: &mut Vec<u8>, size: u64| {
        let have = u64::try_from(body.len()).unwrap_or(u64::MAX);
        if have.saturating_add(size) > limit {
            return Err(too_large());
        }
        let read = input.take(size).read_to_end(body).map_err(read_error)?;
        if u64::try_from(read).is_ok_and(|n| n == size) {
            Ok(())
        } else {
            Err(cut())
        }
    };
    if matches!(response.status, 204 | 304) {
        return Ok(body);
    }
    if has_token(response, "transfer-encoding", "chunked") {
        loop {
            let mut line = Vec::new();
            input
                .by_ref()
                .take(1024)
                .read_until(b'\n', &mut line)
                .map_err(read_error)?;
            let line = String::from_utf8_lossy(&line);
            let size = line.split(';').next().unwrap_or_default().trim();
            let size = u64::from_str_radix(size, 16).map_err(|_| cut())?;
            if size == 0 {
                return Ok(body);
            }
            read_exactly(&mut input, &mut body, size)?;
            read_exactly(&mut input, &mut Vec::new(), 2)?;
        }
    }
    if let Some(length) = response.header("content-length") {
        let length = length.trim().parse().map_err(|_| cut())?;
        read_exactly(&mut input, &mut body, length)?;
        return Ok(body);
    }
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut body)
        .map_err(read_error)?;
    if u64::try_from(body.len()).is_ok_and(|n| n > limit) {
        return Err(too_large());
    }
    Ok(body)
}

/// Received messages as one JSON array. A message that is JSON is an element as it came; any
/// other is a string.
struct Transcript(String);

impl Transcript {
    fn new() -> Self {
        Self(String::from("["))
    }

    /// Adds a message, unless that makes more than `limit` bytes.
    fn push(&mut self, text: &str, limit: usize) -> bool {
        // Read inside an array, so that a text that is only valid next to others is no element,
        // and one that is nested too deep to be read back is none either.
        let alone = serde_json::from_str::<Vec<serde_json::Value>>(&format!("[{text}]"));
        let element = if alone.is_ok_and(|values| values.len() == 1) {
            text.trim().to_string()
        } else {
            serde_json::Value::from(text).to_string()
        };
        if self.0.len().saturating_add(element.len()) > limit {
            return false;
        }
        self.0.push_str(if self.0.len() > 1 { ",\n" } else { "\n" });
        self.0.push_str(&element);
        true
    }

    fn finish(mut self) -> String {
        if self.0.len() > 1 {
            self.0.push('\n');
        }
        self.0.push(']');
        self.0
    }
}

fn close_of(frame: Option<CloseFrame>) -> SocketClose {
    frame.map_or_else(
        || SocketClose {
            // What the protocol calls a goodbye without a code.
            code: 1005,
            reason: String::new(),
        },
        |frame| SocketClose {
            code: frame.code.into(),
            reason: frame.reason.as_str().to_string(),
        },
    )
}

/// Opens the WebSocket `request` asks for, sends its messages, and receives until the server
/// closes it, a limit is reached or the caller cancels. An answer that opens no socket is
/// returned as it is; a redirect is not followed.
pub(crate) fn run(
    agent: &Agent,
    request: &PreparedRequest,
    plan: &SocketPlan,
    max_body: u64,
    time: Duration,
    hooks: &dyn SendHooks,
    wire: &Wire,
) -> Result<HttpResponse, HttpError> {
    let _active = wire.activate();
    let connect_time = plan.connect_time.map_or(time, |own| own.min(time));
    wire.allow(connect_time);
    let started = Instant::now();
    let since = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let uri = http_url(&request.url)?;
    let origin = CookieOrigin::parse(&request.url);
    let cookies = match &origin {
        Some(origin) if request.header("cookie").is_none() => hooks.cookie_header(origin),
        _ => None,
    };
    let key = generate_key();
    let head = opening(request, &uri, cookies.as_deref(), &key)?;
    let mut pipe = connect(agent, &uri, wire)?;
    pipe.write_all(&head).map_err(read_error)?;
    let mut patient = Patient {
        pipe: &mut pipe,
        wire,
    };
    let (mut response, rest) = read_head(&mut patient)?;
    response.final_url.clone_from(&request.url);
    if let Some(origin) = &origin {
        let set_cookie: Vec<String> = response
            .headers
            .iter()
            .filter(|(k, _)| k == http::header::SET_COOKIE.as_str())
            .map(|(_, v)| v.clone())
            .collect();
        if !set_cookie.is_empty() {
            hooks.store_cookies(origin, &set_cookie);
        }
    }
    if response.status != 101 {
        let body = read_body(&response, rest, patient, max_body)?;
        response.body_bytes = body.len();
        response.body = String::from_utf8_lossy(&body).into_owned();
        response.duration_ms = started.elapsed().as_millis();
        return Ok(response);
    }
    if let Some(why) = refusal(&response, request, &key) {
        return Err(HttpError::InvalidResponse(why.to_string()));
    }
    hooks.stream_news(StreamNews::Opened {
        status: response.status,
        reason: response.reason.clone(),
        protocol: response.protocol().to_string(),
    });

    let limits = hooks.stream_limits();
    wire.allow(limits.time.unwrap_or(time));
    let largest = usize::try_from(limits.bytes).unwrap_or(usize::MAX);
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .max_message_size(Some(largest))
        .max_frame_size(Some(largest));
    let mut socket = WebSocket::from_partially_read(pipe, rest, Role::Client, Some(config));
    let mut waiting: VecDeque<String> = plan.messages.iter().cloned().collect();
    let mut transcript = Transcript::new();
    let mut count = 0;
    let mut pinged = Instant::now();
    // Once the server said goodbye: until when it may close the connection.
    let mut closing: Option<Instant> = None;
    let end = loop {
        if wire.cancelled() {
            break StreamEnd::Cancelled;
        }
        if closing.is_some_and(|until| Instant::now() >= until) {
            break StreamEnd::Closed;
        }
        if count >= limits.count {
            break StreamEnd::CountLimit;
        }
        if wire.left().is_zero() {
            break StreamEnd::TimeLimit;
        }
        if closing.is_none() {
            if let Some(text) = waiting.pop_front().or_else(|| hooks.next_message()) {
                if socket.send(Message::text(text.as_str())).is_err() {
                    break StreamEnd::Broken;
                }
                hooks.stream_news(StreamNews::Message(SocketMessage {
                    sent: true,
                    text,
                    at_ms: since(),
                }));
            }
            if plan.keep_alive.is_some_and(|k| pinged.elapsed() >= k) {
                pinged = Instant::now();
                if socket
                    .send(Message::Ping(tungstenite::Bytes::new()))
                    .is_err()
                {
                    break StreamEnd::Broken;
                }
            }
        }
        // More to send goes out without a pause, but what the server sends is taken in between.
        socket.get_mut().wait = if waiting.is_empty() {
            STEP
        } else {
            Duration::from_millis(1)
        };
        let text = match socket.read() {
            Ok(Message::Text(text)) => text.as_str().to_string(),
            Ok(Message::Binary(data)) => String::from_utf8(data.to_vec())
                .unwrap_or_else(|_| format!("({} bytes of binary data)", data.len())),
            Ok(Message::Close(frame)) => {
                response.close = Some(close_of(frame));
                closing = Some(Instant::now() + CLOSE_TIME);
                continue;
            }
            Ok(_) => continue,
            Err(SocketError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(SocketError::ConnectionClosed | SocketError::AlreadyClosed) => {
                break StreamEnd::Closed;
            }
            Err(_) if closing.is_some() => break StreamEnd::Closed,
            Err(SocketError::Capacity(_)) => break StreamEnd::SizeLimit,
            Err(_) if wire.cancelled() => break StreamEnd::Cancelled,
            Err(_) => break StreamEnd::Broken,
        };
        if !transcript.push(&text, largest) {
            break StreamEnd::SizeLimit;
        }
        count += 1;
        hooks.stream_news(StreamNews::Message(SocketMessage {
            sent: false,
            text,
            at_ms: since(),
        }));
    };
    if !matches!(end, StreamEnd::Closed | StreamEnd::Broken) {
        // After a message that is too large, the rest of it stands in the way of any answer.
        say_goodbye(&mut socket, end != StreamEnd::SizeLimit);
    }
    response.stream = Some(StreamInfo {
        kind: StreamKind::Messages,
        count,
        end,
    });
    response.body = transcript.finish();
    response.body_bytes = response.body.len();
    response.duration_ms = started.elapsed().as_millis();
    Ok(response)
}

/// Closes the socket as the protocol asks, without waiting long for the server.
fn say_goodbye(socket: &mut WebSocket<Pipe>, listen: bool) {
    // The time of the request may be over, and it may have been cancelled.
    let wire = Wire::new(Arc::new(AtomicBool::new(false)), CLOSE_TIME);
    let _active = wire.activate();
    let normal = CloseFrame {
        code: 1000.into(),
        reason: "".into(),
    };
    if socket.close(Some(normal)).is_err() || !listen {
        return;
    }
    while !wire.left().is_zero() {
        match socket.read() {
            Ok(_) => {}
            Err(SocketError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_is_always_json() -> Result<(), serde_json::Error> {
        let deep = format!("{}{}", "[".repeat(127), "]".repeat(127));
        let texts = [
            "{\"a\": 1}",
            "plain \"text\"",
            "1,2",
            "",
            " ",
            "] , [",
            "\"\\ud800\"",
            " 7 ",
            "\u{1}",
            &deep,
        ];
        let mut transcript = Transcript::new();
        for text in texts {
            assert!(transcript.push(text, usize::MAX));
        }
        let values: Vec<serde_json::Value> = serde_json::from_str(&transcript.finish())?;
        assert_eq!(values.len(), texts.len());
        assert_eq!(values[0]["a"], 1);
        assert_eq!(values[7], 7);
        for i in [1, 2, 3, 4, 5, 6, 8, 9] {
            assert_eq!(values[i], texts[i]);
        }
        assert!(!Transcript::new().push("12345", 5));
        assert_eq!(Transcript::new().finish(), "[]");
        Ok(())
    }
}
