//! HTTP/2 on a connection whose server chose it, one request at a time.
//!
//! The `h2` crate does the protocol. It is made for an async runtime; here the thread that sends
//! the request drives it: it lets `h2` do all it can, then waits for the server's next bytes.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use bytes::Bytes;
use h2::client::{ResponseFuture, SendRequest};
use h2::{Reason, RecvStream, SendStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use ureq::http::{self, HeaderMap, HeaderName, HeaderValue, header};
use ureq::unversioned::transport::{NextTimeout, Transport};

use crate::encode::base64_encode;
use crate::prepare::PreparedRequest;
use crate::tls::authority;
use crate::{HttpError, transport::map_error};

/// How much of a response the server may send before it is read.
const STREAM_WINDOW: u32 = 1024 * 1024;
/// How long a connection without a request is kept for the next one, and how many are kept.
const IDLE_AGE: Duration = Duration::from_secs(15);
const IDLE_MAX: usize = 8;
/// Headers of the connection itself, which HTTP/2 does not have.
const HTTP1_HEADERS: [&str; 6] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
    "http2-settings",
];

/// Why a request got no answer.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The server did not look at the request, so it can go out again on a new connection.
    NotSent,
    /// The server wants this request over HTTP/1.1. It did not look at it either.
    WantsHttp1,
    Other(HttpError),
}

struct Io {
    transport: Box<dyn Transport>,
    deadline: Instant,
    ended: bool,
    /// The error behind the one `h2` reports.
    error: Option<ureq::Error>,
}

impl Io {
    fn timeout(&self) -> NextTimeout {
        NextTimeout {
            after: self
                .deadline
                .saturating_duration_since(Instant::now())
                .into(),
            ..NextTimeout::default()
        }
    }

    /// Keeps `error` for the user and returns what `h2` gets.
    fn failed(&mut self, error: ureq::Error) -> io::Error {
        self.error = Some(error);
        io::ErrorKind::BrokenPipe.into()
    }
}

#[derive(Clone)]
struct SharedIo(Arc<Mutex<Io>>);

impl SharedIo {
    fn lock(&self) -> MutexGuard<'_, Io> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for bytes from the server.
    fn wait(&self) -> Result<(), ureq::Error> {
        let mut io = self.lock();
        let timeout = io.timeout();
        if timeout.after.is_zero() {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        io.ended |= !io.transport.await_input(timeout)?;
        Ok(())
    }
}

impl AsyncRead for SharedIo {
    /// Takes what has arrived. [`SharedIo::wait`] gets more.
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut io = self.lock();
        let ended = io.ended;
        let buffers = io.transport.buffers();
        let input = buffers.input();
        if input.is_empty() {
            return if ended {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            };
        }
        let amount = input.len().min(out.remaining());
        out.put_slice(&input[..amount]);
        buffers.input_consume(amount);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for SharedIo {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut io = self.lock();
        let timeout = io.timeout();
        let output = io.transport.buffers().output();
        let amount = data.len().min(output.len());
        output[..amount].copy_from_slice(&data[..amount]);
        Poll::Ready(match io.transport.transmit_output(amount, timeout) {
            Ok(()) => Ok(amount),
            Err(e) => Err(io.failed(e)),
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Set when `h2` has more to do without new bytes from the server.
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The part of a request body that is still to go.
struct Upload {
    stream: SendStream<Bytes>,
    rest: Bytes,
}

impl Upload {
    /// Sends as much as the server takes now.
    fn pump(&mut self, cx: &mut Context<'_>) {
        while !self.rest.is_empty() {
            self.stream.reserve_capacity(self.rest.len());
            match self.stream.poll_capacity(cx) {
                Poll::Ready(Some(Ok(room))) => {
                    let part = self.rest.split_to(room.min(self.rest.len()));
                    let last = self.rest.is_empty();
                    if !part.is_empty() && self.stream.send_data(part, last).is_err() {
                        self.rest.clear();
                    }
                }
                Poll::Pending => return,
                // The server wants no more of it. The response tells why.
                Poll::Ready(_) => self.rest.clear(),
            }
        }
    }
}

/// An open connection that speaks HTTP/2.
struct Connection {
    send: SendRequest<Bytes>,
    driver: h2::client::Connection<SharedIo, Bytes>,
    io: SharedIo,
    closed: bool,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection").finish_non_exhaustive()
    }
}

/// Polls `step` until it is done, and waits for the server in between.
fn drive<T>(
    io: &SharedIo,
    mut step: impl FnMut(&mut Context<'_>) -> Poll<Result<T, h2::Error>>,
) -> Result<T, Failure> {
    let woken = Arc::new(Woken(AtomicBool::new(false)));
    let waker = Waker::from(Arc::clone(&woken));
    let mut cx = Context::from_waker(&waker);
    loop {
        woken.0.store(false, Ordering::Relaxed);
        if let Poll::Ready(done) = step(&mut cx) {
            return done.map_err(|e| failure(io, &e));
        }
        if !woken.0.load(Ordering::Relaxed) {
            io.wait().map_err(|e| Failure::Other(map_error(e)))?;
        }
    }
}

fn failure(io: &SharedIo, error: &h2::Error) -> Failure {
    if let Some(cause) = io.lock().error.take() {
        return Failure::Other(map_error(cause));
    }
    match error.reason() {
        Some(Reason::HTTP_1_1_REQUIRED) if error.is_remote() => Failure::WantsHttp1,
        Some(Reason::REFUSED_STREAM) if error.is_remote() => Failure::NotSent,
        _ => Failure::Other(HttpError::InvalidResponse(format!("HTTP/2: {error}"))),
    }
}

impl Connection {
    fn open(transport: Box<dyn Transport>, deadline: Instant) -> Result<Self, Failure> {
        let io = SharedIo(Arc::new(Mutex::new(Io {
            transport,
            deadline,
            ended: false,
            error: None,
        })));
        let mut builder = h2::client::Builder::new();
        builder
            .enable_push(false)
            .initial_window_size(STREAM_WINDOW)
            .initial_connection_window_size(STREAM_WINDOW);
        let mut handshake = Box::pin(builder.handshake(io.clone()));
        let (send, driver) = drive(&io, |cx| handshake.as_mut().poll(cx))?;
        Ok(Self {
            send,
            driver,
            io,
            closed: false,
        })
    }

    /// Runs the connection until `step` is done.
    fn run<T>(
        &mut self,
        mut step: impl FnMut(&mut SendRequest<Bytes>, &mut Context<'_>) -> Poll<Result<T, h2::Error>>,
    ) -> Result<T, Failure> {
        let Self {
            send,
            driver,
            io,
            closed,
        } = self;
        let mut ended = None;
        let out = drive(io, |cx| {
            let mut advance = |cx: &mut Context<'_>| {
                if !*closed && let Poll::Ready(end) = Pin::new(&mut *driver).poll(cx) {
                    *closed = true;
                    ended = end.err();
                }
                *closed
            };
            advance(cx);
            if let Poll::Ready(done) = step(send, cx) {
                // What the step queued goes out now: nothing runs until the next call.
                advance(cx);
                return Poll::Ready(done.map(Some));
            }
            if advance(cx) {
                // The step may have got its last news from the connection just now.
                return match step(send, cx) {
                    Poll::Ready(done) => Poll::Ready(done.map(Some)),
                    Poll::Pending => Poll::Ready(ended.take().map_or(Ok(None), Err)),
                };
            }
            Poll::Pending
        })?;
        out.ok_or_else(|| {
            Failure::Other(HttpError::InvalidResponse(String::from(
                "the server closed the HTTP/2 connection",
            )))
        })
    }

    fn reusable(&mut self) -> bool {
        !self.closed && self.io.lock().transport.is_open()
    }
}

/// Connections without a request, for the next one to the same server.
#[derive(Debug, Default)]
pub(crate) struct Pool(Mutex<Vec<(String, Instant, Connection)>>);

impl Pool {
    fn lock(&self) -> MutexGuard<'_, Vec<(String, Instant, Connection)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, authority: &str) -> Option<Connection> {
        let mut idle = self.lock();
        idle.retain(|(_, since, _)| since.elapsed() < IDLE_AGE);
        while let Some(at) = idle.iter().rposition(|(key, _, _)| key == authority) {
            let (_, _, mut connection) = idle.remove(at);
            if connection.reusable() {
                return Some(connection);
            }
        }
        None
    }

    fn put(&self, authority: String, connection: Connection) {
        let mut idle = self.lock();
        if idle.len() >= IDLE_MAX {
            idle.remove(0);
        }
        idle.push((authority, Instant::now(), connection));
    }
}

/// The start of a response.
#[derive(Debug)]
pub(crate) struct Head {
    pub status: http::StatusCode,
    pub headers: HeaderMap,
    pub body: Body,
}

/// A response body as it arrives, still compressed if it was sent so.
pub(crate) struct Body {
    stream: RecvStream,
    upload: Option<Upload>,
    chunk: Bytes,
    /// None once the body has ended.
    connection: Option<Connection>,
    authority: String,
    pool: Arc<Pool>,
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Body").finish_non_exhaustive()
    }
}

impl Body {
    fn next_chunk(&mut self) -> Result<(), Failure> {
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        let (stream, upload) = (&mut self.stream, &mut self.upload);
        let chunk = connection.run(|_, cx| {
            if let Some(upload) = upload {
                upload.pump(cx);
            }
            stream.poll_data(cx).map(Option::transpose)
        })?;
        match chunk {
            Some(chunk) => {
                // The window grows by what was read, which `h2` sends with its next step.
                let _ = self.stream.flow_control().release_capacity(chunk.len());
                self.chunk = chunk;
            }
            None => {
                let uploaded = self.upload.as_ref().is_none_or(|u| u.rest.is_empty());
                if let Some(connection) = self.connection.take()
                    && uploaded
                    && !connection.closed
                {
                    self.pool.put(self.authority.clone(), connection);
                }
            }
        }
        Ok(())
    }
}

impl io::Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.chunk.is_empty() && self.connection.is_some() {
            self.next_chunk().map_err(|why| {
                io::Error::other(match why {
                    Failure::Other(e) => e,
                    Failure::NotSent | Failure::WantsHttp1 => HttpError::InvalidResponse(
                        String::from("the server broke the response off"),
                    ),
                })
            })?;
        }
        let part = self.chunk.split_to(out.len().min(self.chunk.len()));
        out[..part.len()].copy_from_slice(&part);
        Ok(part.len())
    }
}

/// `request` as HTTP/2 has it, with the headers `ureq` adds to one over HTTP/1.1.
fn head_of(
    request: &PreparedRequest,
    cookies: Option<&HeaderValue>,
    user_agent: &str,
) -> Result<http::Request<()>, HttpError> {
    let invalid = |e: &dyn fmt::Display| HttpError::InvalidUrl(format!("{}: {e}", request.url));
    let uri: http::Uri = request.url.parse().map_err(|e| invalid(&e))?;
    let mut headers = HeaderMap::new();
    let mut host = None;
    for (name, value) in &request.headers {
        let name = HeaderName::try_from(name.as_str()).map_err(|e| invalid(&e))?;
        let value = HeaderValue::from_str(value).map_err(|e| invalid(&e))?;
        if name == header::HOST {
            host = Some(value);
        } else if !HTTP1_HEADERS.contains(&name.as_str())
            && (name != header::TE || value == "trailers")
        {
            headers.append(name, value);
        }
    }
    if let Some(cookies) = cookies {
        headers.append(header::COOKIE, cookies.clone());
    }
    // `https://name:password@host/`: the address in HTTP/2 has no place for them.
    let full = uri.authority().map_or("", |a| a.as_str());
    let (login, bare) = full.rsplit_once('@').unwrap_or(("", full));
    if !login.is_empty() && !headers.contains_key(header::AUTHORIZATION) {
        let (name, password) = login.split_once(':').unwrap_or((login, ""));
        let basic = base64_encode(format!("{name}:{password}").as_bytes());
        let mut value =
            HeaderValue::from_str(&format!("Basic {basic}")).map_err(|e| invalid(&e))?;
        value.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, value);
    }
    let mut add = |name: HeaderName, value: &str| {
        if !headers.contains_key(&name)
            && let Ok(value) = HeaderValue::from_str(value)
        {
            headers.insert(name, value);
        }
    };
    add(header::ACCEPT_ENCODING, "gzip, br");
    add(header::USER_AGENT, user_agent);
    add(header::ACCEPT, "*/*");
    if !request.body.is_empty() {
        add(header::CONTENT_LENGTH, &request.body.len().to_string());
    }
    let bare = host.as_ref().and_then(|h| h.to_str().ok()).unwrap_or(bare);
    let uri = http::Uri::builder()
        .scheme("https")
        .authority(bare)
        .path_and_query(uri.path_and_query().map_or("/", |p| p.as_str()))
        .build()
        .map_err(|e| invalid(&e))?;
    let mut head = http::Request::builder()
        .method(request.method.as_http_verb())
        .uri(uri)
        .version(http::Version::HTTP_2)
        .body(())
        .map_err(|e| invalid(&e))?;
    *head.headers_mut() = headers;
    Ok(head)
}

/// What a request goes out with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sending<'a> {
    pub request: &'a PreparedRequest,
    pub cookies: Option<&'a HeaderValue>,
    pub user_agent: &'a str,
    pub deadline: Instant,
}

/// Sends the request on a connection kept from an earlier one. None when there is none, or when
/// it turned out to be closed before the server looked at the request.
pub(crate) fn send_kept(
    sending: Sending<'_>,
    uri: &http::Uri,
    pool: &Arc<Pool>,
) -> Option<Result<Head, Failure>> {
    let mut connection = pool.take(&authority(uri))?;
    {
        let mut io = connection.io.lock();
        io.deadline = sending.deadline;
    }
    if connection.run(|send, cx| send.poll_ready(cx)).is_err() {
        return None;
    }
    match exchange(connection, sending, uri, pool) {
        Err(Failure::NotSent) => None,
        other => Some(other),
    }
}

/// Sends the request on a new connection.
pub(crate) fn send_on(
    transport: Box<dyn Transport>,
    sending: Sending<'_>,
    uri: &http::Uri,
    pool: &Arc<Pool>,
) -> Result<Head, Failure> {
    let connection = Connection::open(transport, sending.deadline)?;
    exchange(connection, sending, uri, pool)
}

fn exchange(
    mut connection: Connection,
    sending: Sending<'_>,
    uri: &http::Uri,
    pool: &Arc<Pool>,
) -> Result<Head, Failure> {
    let mut head = Some(
        head_of(sending.request, sending.cookies, sending.user_agent).map_err(Failure::Other)?,
    );
    let body = Bytes::from(sending.request.body.clone());
    let mut answer: Option<ResponseFuture> = None;
    let mut upload: Option<Upload> = None;
    let response = connection.run(|send, cx| {
        if head.is_some() {
            match send.poll_ready(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
            if let Some(head) = head.take() {
                let (future, stream) = send.send_request(head, body.is_empty())?;
                answer = Some(future);
                upload = (!body.is_empty()).then(|| Upload {
                    stream,
                    rest: body.clone(),
                });
            }
        }
        if let Some(upload) = &mut upload {
            upload.pump(cx);
        }
        match &mut answer {
            Some(answer) => Pin::new(answer).poll(cx),
            None => Poll::Pending,
        }
    })?;
    let (parts, stream) = response.into_parts();
    Ok(Head {
        status: parts.status,
        headers: parts.headers,
        body: Body {
            stream,
            upload,
            chunk: Bytes::new(),
            connection: Some(connection),
            authority: authority(uri),
            pool: Arc::clone(pool),
        },
    })
}
