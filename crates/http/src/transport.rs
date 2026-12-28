//! Sending a [`PreparedRequest`] over plain TCP or TLS (`rustls`, with the platform's certificate
//! store): HTTP/1.1 through `ureq`, and HTTP/2 when a TLS server chooses it (see `http2`).

use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use apicraft_core::HttpMethod;

use ureq::Agent;
use ureq::http;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{ConnectProxyConnector, Connector};

use crate::cookies::CookieOrigin;
use crate::http2::{self, Failure, Pool, Sending};
use crate::prepare::PreparedRequest;
use crate::socket::{self, HandOver};
use crate::sse::{EventParser, ServerEvent, is_event_stream};
use crate::stream::{StreamEnd, StreamInfo, StreamKind, StreamLimits, StreamNews};
use crate::tls::{Http1Only, Http2Chosen, TlsConnector};
use crate::wire::{Wire, WireConnector};
use crate::{HttpError, HttpResponse};

/// What a transport sends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportOptions {
    pub timeout: Duration,
    pub follow_redirects: bool,
    pub max_redirects: u32,
    /// Check the server's TLS certificate. Turn off only for local self-signed servers.
    pub verify_tls: bool,
    /// The largest response body read, in bytes.
    pub max_body_bytes: u64,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            follow_redirects: true,
            max_redirects: 10,
            verify_tls: true,
            max_body_bytes: 64 * 1024 * 1024,
        }
    }
}

/// What the caller of a transport decides for each request on the wire, redirects included.
pub trait SendHooks {
    /// Whether the redirect that leads to `next` may be followed. `same_origin` tells whether it
    /// stays on the scheme, host and port of the request that was redirected.
    ///
    /// # Errors
    /// The reason it may not; the send then fails with [`HttpError::Refused`].
    fn allow_redirect(&self, next: &PreparedRequest, same_origin: bool) -> Result<(), String>;

    /// The `Cookie` header for a request to `origin` that has none of its own.
    fn cookie_header(&self, origin: &CookieOrigin) -> Option<String>;

    /// Takes in the `Set-Cookie` headers of a response from `origin`.
    fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]);

    /// Stops the request, or the stream it opened, once it is set.
    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::default()
    }

    /// When a response that is a stream is stopped.
    fn stream_limits(&self) -> StreamLimits {
        StreamLimits::default()
    }

    /// Hears of a stream while it runs. The transport waits for this call to return.
    fn stream_news(&self, _: StreamNews) {}

    /// The next message to send on the open WebSocket, after those of the request. Asked again
    /// and again, so it must not wait.
    fn next_message(&self) -> Option<String> {
        None
    }
}

/// Follows every redirect and keeps no cookies.
struct NoHooks;

impl SendHooks for NoHooks {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn cookie_header(&self, _: &CookieOrigin) -> Option<String> {
        None
    }

    fn store_cookies(&self, _: &CookieOrigin, _: &[String]) {}
}

/// Something that sends prepared requests. Tests and embedders can supply their own.
pub trait HttpTransport: fmt::Debug + Send + Sync {
    /// Sends `request`, asking `hooks` about every redirect before following it and about the
    /// cookies of every request and response.
    fn send_with(
        &self,
        request: &PreparedRequest,
        hooks: &dyn SendHooks,
    ) -> Result<HttpResponse, HttpError>;

    /// Sends `request` without cookies, following redirects anywhere.
    fn send(&self, request: &PreparedRequest) -> Result<HttpResponse, HttpError> {
        self.send_with(request, &NoHooks)
    }
}

/// The default transport, on `ureq` with `rustls`, and `h2` for servers that choose HTTP/2.
pub struct UreqTransport {
    agent: Agent,
    options: TransportOptions,
    /// Idle HTTP/2 connections. `ureq` keeps those of HTTP/1.1.
    http2: Arc<Pool>,
    http1_only: Http1Only,
    /// Opens connections for WebSockets, which are HTTP/1.1 and never used again.
    sockets: Agent,
}

/// What APICraft calls itself unless the request has a `User-Agent`.
pub(crate) const USER_AGENT: &str = concat!("APICraft/", env!("CARGO_PKG_VERSION"));

impl fmt::Debug for UreqTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UreqTransport")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new(TransportOptions::default())
    }
}

impl UreqTransport {
    #[must_use]
    pub fn new(options: TransportOptions) -> Self {
        Self::with_proxy(options, ureq::Proxy::try_from_env())
    }

    pub(crate) fn with_proxy(options: TransportOptions, proxy: Option<ureq::Proxy>) -> Self {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .disable_verification(!options.verify_tls)
            .build();
        let config = Agent::config_builder()
            .http_status_as_error(false)
            // Redirects are followed here, not in ureq, so each one can be checked first.
            .max_redirects(0)
            .proxy(proxy)
            .user_agent(USER_AGENT)
            .tls_config(tls)
            .build();
        let http1_only = Http1Only::default();
        // The request for a tunnel through a proxy goes out over HTTP/1.1.
        if let Some(proxy) = config.proxy() {
            http1_only.add(proxy.uri());
        }
        // The steps of ureq's own connector, with our waiting and our TLS.
        let agent = Agent::with_parts(
            config.clone(),
            ().chain(ConnectProxyConnector::default())
                .chain(WireConnector::default())
                .chain(TlsConnector::new(options.verify_tls, http1_only.clone())),
            DefaultResolver::default(),
        );
        let proxied = config.proxy().is_some();
        let sockets = Agent::with_parts(
            config,
            ().chain(ConnectProxyConnector::default())
                .chain(WireConnector::default())
                .chain(TlsConnector::http1(options.verify_tls))
                .chain(HandOver { proxied }),
            DefaultResolver::default(),
        );
        Self {
            agent,
            sockets,
            options,
            http2: Arc::default(),
            http1_only,
        }
    }

    #[must_use]
    pub fn options(&self) -> &TransportOptions {
        &self.options
    }
}

pub(crate) fn map_error(err: ureq::Error) -> HttpError {
    match err {
        ureq::Error::Io(e) => HttpError::Io(e),
        // There is one time limit, whichever step it runs out in.
        ureq::Error::Timeout(_) => HttpError::Timeout(String::from("global")),
        ureq::Error::BadUri(u) => HttpError::InvalidUrl(u),
        ureq::Error::Tls(m) => HttpError::Tls(m.to_string()),
        ureq::Error::Rustls(e) => HttpError::Tls(e.to_string()),
        other => HttpError::Other(other.to_string()),
    }
}

/// The body of a response, on its way.
enum Payload {
    Http1(ureq::Body),
    Http2(Box<dyn Read + Send>),
}

impl Payload {
    fn reader(&mut self) -> Box<dyn Read + '_> {
        match self {
            Self::Http1(body) => Box::new(body.as_reader()),
            Self::Http2(body) => Box::new(body),
        }
    }

    /// The rest of the body. More than `limit` bytes are an error.
    fn read_all(&mut self, limit: u64) -> Result<Vec<u8>, HttpError> {
        match self {
            Self::Http1(body) => body
                .with_config()
                .limit(limit)
                .read_to_vec()
                .map_err(map_error),
            Self::Http2(body) => {
                let mut bytes = Vec::new();
                body.take(limit.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(read_error)?;
                if u64::try_from(bytes.len()).is_ok_and(|n| n > limit) {
                    return Err(map_error(ureq::Error::BodyExceedsLimit(limit)));
                }
                Ok(bytes)
            }
        }
    }
}

/// The error behind one that came through [`Read`].
pub(crate) fn read_error(e: std::io::Error) -> HttpError {
    match e.downcast::<HttpError>() {
        Ok(inner) => inner,
        Err(e) => map_error(e.into()),
    }
}

/// One response, and where it came from.
struct Hop {
    status: http::StatusCode,
    version: http::Version,
    headers: http::HeaderMap,
    body: Payload,
    uri: http::Uri,
}

impl Hop {
    fn http1(response: http::Response<ureq::Body>, uri: http::Uri) -> Self {
        let (parts, body) = response.into_parts();
        Self {
            status: parts.status,
            version: parts.version,
            headers: parts.headers,
            body: Payload::Http1(body),
            uri,
        }
    }

    /// Unpacks a compressed body, and then leaves out the headers about it, as `ureq` does.
    fn http2(head: http2::Head, uri: http::Uri) -> Self {
        let mut headers = head.headers;
        let encoding = headers
            .get(http::header::CONTENT_ENCODING)
            .map(|v| v.as_bytes().to_ascii_lowercase());
        let body: Box<dyn Read + Send> = match encoding.as_deref() {
            Some(b"gzip") => Box::new(flate2::read::MultiGzDecoder::new(head.body)),
            Some(b"br") => Box::new(brotli_decompressor::Decompressor::new(head.body, 4096)),
            _ => Box::new(head.body),
        };
        if matches!(encoding.as_deref(), Some(b"gzip" | b"br")) {
            headers.remove(http::header::CONTENT_ENCODING);
            headers.remove(http::header::CONTENT_LENGTH);
        }
        Self {
            status: head.status,
            version: http::Version::HTTP_2,
            headers,
            body: Payload::Http2(body),
            uri,
        }
    }
}

/// What became of a request that was to go out over HTTP/1.1.
enum Sent {
    Http1(Hop),
    /// Nothing was sent: the server chose HTTP/2.
    Http2(Box<Http2Chosen>),
}

impl UreqTransport {
    /// Sends `request` alone, without following a redirect.
    fn send_once(
        &self,
        request: &PreparedRequest,
        cookies: Option<String>,
        wire: &Wire,
    ) -> Result<Hop, HttpError> {
        let cookies = cookies
            .map(|cookies| {
                // Marked sensitive, so debug logs leave the value out.
                let mut value = http::HeaderValue::from_str(&cookies).map_err(|_| {
                    HttpError::Other(String::from("a stored cookie cannot be sent"))
                })?;
                value.set_sensitive(true);
                Ok(value)
            })
            .transpose()?;
        let sending = Sending {
            request,
            cookies: cookies.as_ref(),
            user_agent: USER_AGENT,
        };
        let uri: http::Uri = request
            .url
            .parse()
            .map_err(|e| HttpError::InvalidUrl(format!("{}: {e}", request.url)))?;
        let mut kept = (uri.scheme() == Some(&http::uri::Scheme::HTTPS))
            .then(|| http2::send_kept(sending, &uri, &self.http2))
            .flatten();
        // A server may refuse HTTP/2 for a request it has not looked at; then it goes out again.
        for _ in 0..3 {
            let answer = match kept.take() {
                Some(answer) => answer,
                None => {
                    let left = wire.left();
                    if left.is_zero() {
                        return Err(HttpError::Timeout(String::from("global")));
                    }
                    match self.send_http1(request, cookies.as_ref(), left)? {
                        Sent::Http1(hop) => return Ok(hop),
                        Sent::Http2(chosen) => {
                            http2::send_on(chosen.transport, sending, &uri, &self.http2)
                        }
                    }
                }
            };
            match answer {
                Ok(head) => return Ok(Hop::http2(head, uri)),
                Err(Failure::WantsHttp1) => self.http1_only.add(&uri),
                Err(Failure::NotSent) => {}
                Err(Failure::Other(e)) => return Err(e),
            }
        }
        Err(HttpError::InvalidResponse(String::from(
            "the server refused the request over HTTP/2",
        )))
    }

    /// Sends `request` over HTTP/1.1, unless the server chooses HTTP/2 while the connection opens.
    fn send_http1(
        &self,
        request: &PreparedRequest,
        cookies: Option<&http::HeaderValue>,
        timeout: Duration,
    ) -> Result<Sent, HttpError> {
        let mut builder = http::Request::builder()
            .method(request.method.as_http_verb())
            .uri(&request.url);
        for (k, v) in &request.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        if let Some(cookies) = cookies {
            builder = builder.header(http::header::COOKIE, cookies);
        }
        let invalid = |e: http::Error| HttpError::InvalidUrl(format!("{}: {e}", request.url));
        let uri;
        let result = if request.body.is_empty() {
            let req = builder.body(()).map_err(invalid)?;
            uri = req.uri().clone();
            let req = self
                .agent
                .configure_request(req)
                // The rest of the time is kept by the `Wire`.
                .timeout_resolve(Some(timeout))
                .timeout_connect(Some(timeout))
                .build();
            self.agent.run(req)
        } else {
            let req = builder.body(request.body.clone()).map_err(invalid)?;
            uri = req.uri().clone();
            let req = self
                .agent
                .configure_request(req)
                // The rest of the time is kept by the `Wire`.
                .timeout_resolve(Some(timeout))
                .timeout_connect(Some(timeout))
                .build();
            self.agent.run(req)
        };
        match result {
            Ok(response) => Ok(Sent::Http1(Hop::http1(response, uri))),
            Err(ureq::Error::Other(why)) => match why.downcast::<Http2Chosen>() {
                Ok(chosen) => Ok(Sent::Http2(chosen)),
                Err(why) => Err(map_error(ureq::Error::Other(why))),
            },
            Err(e) => Err(map_error(e)),
        }
    }

    fn read(
        &self,
        hop: Hop,
        earlier: Duration,
        started: Instant,
        wire: &Wire,
        hooks: &dyn SendHooks,
    ) -> Result<HttpResponse, HttpError> {
        let Hop {
            status,
            version,
            headers,
            mut body,
            uri,
        } = hop;
        let http_version = format!("{version:?}");
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), header_text(v)))
            .collect();
        let mut response = HttpResponse {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").to_string(),
            http_version,
            headers,
            final_url: uri.to_string(),
            ..HttpResponse::default()
        };
        let bytes = if response.header("content-type").is_some_and(is_event_stream) {
            hooks.stream_news(StreamNews::Opened {
                status: response.status,
                reason: response.reason.clone(),
                protocol: response.protocol().to_string(),
            });
            let limits = hooks.stream_limits();
            wire.allow(limits.time.unwrap_or(self.options.timeout));
            let (bytes, info) = read_events(&mut body, limits, wire, &mut |mut event| {
                event.at_ms =
                    u64::try_from((earlier + started.elapsed()).as_millis()).unwrap_or(u64::MAX);
                hooks.stream_news(StreamNews::Event(event));
            });
            response.stream = Some(info);
            bytes
        } else {
            let bytes = body.read_all(self.options.max_body_bytes)?;
            if wire.cancelled() {
                return Err(HttpError::Cancelled);
            }
            bytes
        };
        response.body_bytes = bytes.len();
        response.body = String::from_utf8_lossy(&bytes).into_owned();
        response.duration_ms = (earlier + started.elapsed()).as_millis();
        Ok(response)
    }
}

/// Reads server-sent events until the stream ends or reaches a limit, and hands each to `news`.
/// Returns the text of the stream as well.
fn read_events(
    body: &mut Payload,
    limits: StreamLimits,
    wire: &Wire,
    news: &mut dyn FnMut(ServerEvent),
) -> (Vec<u8>, StreamInfo) {
    let mut reader = body.reader();
    let mut parser = EventParser::default();
    let mut text = Vec::new();
    let mut chunk = vec![0; 16 * 1024];
    let mut count = 0;
    let end = loop {
        if wire.cancelled() {
            break StreamEnd::Cancelled;
        }
        if count >= limits.count {
            break StreamEnd::CountLimit;
        }
        // A stream that never pauses is not stopped by a wait that takes too long.
        if wire.left().is_zero() {
            break StreamEnd::TimeLimit;
        }
        let read = match reader.read(&mut chunk) {
            // Without a length, a connection we gave up looks like one the server closed.
            Ok(0) if wire.cancelled() => break StreamEnd::Cancelled,
            Ok(0) => break StreamEnd::Closed,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => match read_error(e) {
                HttpError::Timeout(_) => break StreamEnd::TimeLimit,
                _ if wire.cancelled() => break StreamEnd::Cancelled,
                _ => break StreamEnd::Broken,
            },
        };
        let mut full = false;
        for byte in &chunk[..read] {
            if u64::try_from(text.len()).is_ok_and(|n| n >= limits.bytes) {
                full = true;
                break;
            }
            text.push(*byte);
            if let Some(event) = parser.push(*byte) {
                count += 1;
                news(event);
                if count >= limits.count || wire.cancelled() {
                    break;
                }
            }
        }
        if full {
            break StreamEnd::SizeLimit;
        }
    };
    (
        text,
        StreamInfo {
            kind: StreamKind::Events,
            count,
            end,
        },
    )
}

fn header_text(value: &http::HeaderValue) -> String {
    String::from_utf8_lossy(value.as_bytes()).into_owned()
}

/// Where a redirect from `from` to `location` leads. The result is normalised, so whoever checks
/// its host reads the same one the transport connects to.
fn redirect_url(from: &http::Uri, location: &str) -> Result<url::Url, HttpError> {
    let bad = |e: url::ParseError| {
        HttpError::InvalidResponse(format!("location header is malformed: {location}: {e}"))
    };
    let mut next = url::Url::parse(&from.to_string())
        .and_then(|base| base.join(location))
        .map_err(bad)?;
    next.set_fragment(None);
    match next.scheme() {
        "http" | "https" => Ok(next),
        other => Err(HttpError::UnsupportedScheme(other.to_string())),
    }
}

/// The headers of a request that another origin gets as well. Any other header may hold a
/// credential, whatever its name.
const HARMLESS_HEADERS: [&str; 3] = ["accept", "accept-language", "user-agent"];

/// The request that follows a `status` redirect to `next`.
///
/// 307 and 308 repeat the method, but a request that changes data is not sent again; the other
/// redirects become a GET (a HEAD stays one). `Authorization` and a written `Cookie` header are
/// not repeated. Another origin (scheme, host or port) gets only [`HARMLESS_HEADERS`] and never
/// the body: a redirect that asks for the body there is an error. What was left out stays out
/// for the redirects after it.
fn redirected(
    request: &PreparedRequest,
    status: u16,
    next: &url::Url,
    same_origin: bool,
) -> Result<PreparedRequest, HttpError> {
    let method = match (status, request.method) {
        (307 | 308, HttpMethod::Get | HttpMethod::Head | HttpMethod::Options) => request.method,
        (307 | 308, _) => return Err(map_error(ureq::Error::RedirectFailed)),
        (_, HttpMethod::Head) => HttpMethod::Head,
        _ => HttpMethod::Get,
    };
    let body = if matches!(status, 307 | 308) {
        request.body.clone()
    } else {
        Vec::new()
    };
    if !same_origin && !body.is_empty() {
        return Err(HttpError::Other(String::from(
            "redirect not followed: it asks to send the request body to another server",
        )));
    }
    let kept = |name: &str| {
        let one_of = |names: &[&str]| names.iter().any(|h| name.eq_ignore_ascii_case(h));
        if same_origin {
            !one_of(&["authorization", "cookie", "content-length"])
        } else {
            one_of(&HARMLESS_HEADERS)
        }
    };
    Ok(PreparedRequest {
        method,
        url: next.to_string(),
        headers: request
            .headers
            .iter()
            .filter(|(k, _)| kept(k))
            .cloned()
            .collect(),
        body,
        socket: None,
    })
}

impl HttpTransport for UreqTransport {
    fn send_with(
        &self,
        request: &PreparedRequest,
        hooks: &dyn SendHooks,
    ) -> Result<HttpResponse, HttpError> {
        let wire = Wire::new(hooks.cancel_flag(), self.options.timeout);
        let answer = match &request.socket {
            Some(plan) => socket::run(
                &self.sockets,
                request,
                plan,
                self.options.max_body_bytes,
                self.options.timeout,
                hooks,
                &wire,
            ),
            None => self.send_all(request, hooks, &wire),
        };
        if answer.is_err() && wire.cancelled() {
            return Err(HttpError::Cancelled);
        }
        answer
    }
}

impl UreqTransport {
    /// Sends `request` and the requests its redirects lead to.
    fn send_all(
        &self,
        request: &PreparedRequest,
        hooks: &dyn SendHooks,
        wire: &Wire,
    ) -> Result<HttpResponse, HttpError> {
        let _active = wire.activate();
        let mut request = request.clone();
        // Time on the wire so far: a wait for a person's approval between two requests does not
        // count towards the timeout.
        let mut earlier = Duration::ZERO;
        let mut redirects = 0;
        loop {
            let origin = CookieOrigin::parse(&request.url);
            let cookies = match &origin {
                Some(origin) if request.header("cookie").is_none() => hooks.cookie_header(origin),
                _ => None,
            };
            let left = self.options.timeout.saturating_sub(earlier);
            if left.is_zero() {
                return Err(HttpError::Timeout(String::from("global")));
            }
            if wire.cancelled() {
                return Err(HttpError::Cancelled);
            }
            let started = Instant::now();
            wire.allow(left);
            let mut hop = self.send_once(&request, cookies, wire)?;
            if let Some(origin) = &origin {
                let set_cookie: Vec<String> = hop
                    .headers
                    .get_all(http::header::SET_COOKIE)
                    .iter()
                    .map(header_text)
                    .collect();
                if !set_cookie.is_empty() {
                    hooks.store_cookies(origin, &set_cookie);
                }
            }

            let status = hop.status;
            let is_redirect = status.is_redirection() && status != http::StatusCode::NOT_MODIFIED;
            if !is_redirect || !self.options.follow_redirects || self.options.max_redirects == 0 {
                return self.read(hop, earlier, started, wire, hooks);
            }
            if redirects >= self.options.max_redirects {
                return Err(map_error(ureq::Error::TooManyRedirects));
            }
            redirects += 1;
            let location = hop
                .headers
                .get(http::header::LOCATION)
                .map(header_text)
                .ok_or_else(|| {
                    HttpError::InvalidResponse(String::from("missing a location header"))
                })?;
            let next = redirect_url(&hop.uri, &location)?;
            let same_origin = url::Url::parse(&hop.uri.to_string())
                .is_ok_and(|from| from.origin() == next.origin());
            request = redirected(&request, status.as_u16(), &next, same_origin)?;
            // Reading a short body to its end lets the connection be used again.
            let _ = hop.body.read_all(16 * 1024);
            earlier += started.elapsed();
            hooks
                .allow_redirect(&request, same_origin)
                .map_err(HttpError::Refused)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cookies::{CookieJar, unix_now};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Reads a request's head from `stream` and answers it with `head`.
    fn answer(stream: &mut (impl Read + Write), head: &str) -> String {
        let mut request = Vec::new();
        let mut byte = [0u8];
        while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
            request.push(byte[0]);
        }
        let _ = write!(
            stream,
            "HTTP/1.1 {head}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.flush();
        String::from_utf8_lossy(&request).to_ascii_lowercase()
    }

    fn get(url: String) -> PreparedRequest {
        PreparedRequest {
            method: HttpMethod::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            socket: None,
        }
    }

    #[derive(Default)]
    struct JarHooks(Mutex<CookieJar>);

    impl SendHooks for JarHooks {
        fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
            Ok(())
        }

        fn cookie_header(&self, origin: &CookieOrigin) -> Option<String> {
            let jar = self.0.lock().ok()?;
            let pairs: Vec<String> = jar
                .matching(origin, unix_now())
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect();
            (!pairs.is_empty()).then(|| pairs.join("; "))
        }

        fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]) {
            if let Ok(mut jar) = self.0.lock() {
                for header in set_cookie {
                    jar.store(origin, header, unix_now());
                }
            }
        }
    }

    #[test]
    fn secure_cookies_go_back_over_https_only() -> TestResult {
        let made = rcgen::generate_simple_self_signed(vec![String::from("127.0.0.1")])?;
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        // Deprecated for lacking post-quantum algorithms, which this local server does not need.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![made.cert.der().clone()], key.into())?,
        );
        let https = TcpListener::bind("127.0.0.1:0")?;
        let http = TcpListener::bind("127.0.0.1:0")?;
        let (https_port, http_port) = (https.local_addr()?.port(), http.local_addr()?.port());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for head in ["200 OK\r\nSet-Cookie: sid=1; Secure; Path=/", "200 OK"] {
                if let Ok((socket, _)) = https.accept()
                    && let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config))
                {
                    let mut tls = rustls::StreamOwned::new(connection, socket);
                    seen.push(answer(&mut tls, head));
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
            if let Ok((mut socket, _)) = http.accept() {
                seen.push(answer(&mut socket, "200 OK"));
            }
            seen
        });
        let transport = UreqTransport::new(TransportOptions {
            verify_tls: false,
            ..TransportOptions::default()
        });
        let hooks = JarHooks::default();
        for url in [
            format!("https://127.0.0.1:{https_port}/login"),
            format!("https://127.0.0.1:{https_port}/me"),
            format!("http://127.0.0.1:{http_port}/me"),
        ] {
            assert_eq!(transport.send_with(&get(url), &hooks)?.status, 200);
        }
        let seen = server.join().map_err(|_| "server")?;
        assert!(!seen[0].contains("cookie:"));
        assert!(seen[1].contains("cookie: sid=1\r\n"), "{}", seen[1]);
        assert!(!seen[2].contains("cookie:"), "{}", seen[2]);
        Ok(())
    }

    #[test]
    fn redirects_change_the_request_as_browsers_do() -> Result<(), HttpError> {
        let post = PreparedRequest {
            method: HttpMethod::Post,
            url: String::from("http://a.test/x"),
            headers: ["Authorization", "Cookie", "Host", "Content-Length", "X-Own"]
                .map(|h| (String::from(h), String::from("1")))
                .to_vec(),
            body: b"data".to_vec(),
            socket: None,
        };
        let names = |r: &PreparedRequest| -> Vec<String> {
            r.headers.iter().map(|(k, _)| k.clone()).collect()
        };
        let from: http::Uri = post
            .url
            .parse()
            .map_err(|_| HttpError::InvalidUrl(post.url.clone()))?;
        let next = redirect_url(&from, "//b.test/y#part")?;
        assert_eq!(next.as_str(), "http://b.test/y");
        let r = redirected(&post, 303, &next, false)?;
        assert_eq!((r.method, r.body.len()), (HttpMethod::Get, 0));
        assert!(names(&r).is_empty());
        let r = redirected(&post, 302, &next, true)?;
        assert_eq!(names(&r), ["Host", "X-Own"]);
        // A request that changes data is not repeated somewhere else.
        assert!(redirected(&post, 307, &next, true).is_err());
        assert!(redirect_url(&from, "file:///etc/passwd").is_err());
        Ok(())
    }

    #[test]
    fn another_origin_gets_harmless_headers_alone() -> Result<(), Box<dyn std::error::Error>> {
        let first = PreparedRequest {
            headers: [
                "Accept",
                "accept-language",
                "User-Agent",
                "X-Api-Key",
                "Content-Type",
            ]
            .map(|h| (String::from(h), String::from("1")))
            .to_vec(),
            ..get(String::from("http://a.test/x?key=1"))
        };
        let harmless = &first.headers[..3];
        let from: http::Uri = first.url.parse()?;
        for other in ["https://a.test", "http://b.test", "http://a.test:81"] {
            let next = redirect_url(&from, &format!("{other}/y"))?;
            let away = redirected(&first, 307, &next, false)?;
            assert_eq!(away.headers, harmless);
            assert_eq!(away.url, format!("{other}/y"));
            // Back at the first origin, nothing returns.
            let home = redirect_url(&next.as_str().parse()?, "http://a.test/z")?;
            assert_eq!(redirected(&away, 302, &home, false)?.headers, harmless);
        }

        let with_body = PreparedRequest {
            body: b"data".to_vec(),
            ..first.clone()
        };
        let next = redirect_url(&from, "//b.test/y")?;
        let refused = redirected(&with_body, 307, &next, false);
        assert!(refused.is_err_and(|e| e.to_string().contains("request body")));
        assert!(redirected(&with_body, 302, &next, false)?.body.is_empty());
        let near = redirected(&with_body, 308, &redirect_url(&from, "/y")?, true)?;
        assert_eq!((near.body, near.headers), (with_body.body, first.headers));
        Ok(())
    }

    #[test]
    fn stops_after_the_redirect_limit() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                answer(&mut socket, "302 Found\r\nLocation: /again");
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        let limited = |max_redirects, follow_redirects| {
            UreqTransport::new(TransportOptions {
                max_redirects,
                follow_redirects,
                ..TransportOptions::default()
            })
        };
        let looped = limited(3, true).send(&get(url.clone()));
        assert!(looped.is_err_and(|e| e.to_string().contains("too many redirects")));
        assert_eq!(limited(3, false).send(&get(url))?.status, 302);
        Ok(())
    }
}
