//! HTTP/2 against servers in the test process, on loopback addresses alone.

use std::io::{Read, Write};
use std::net::TcpListener as StdListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apicraft_core::HttpMethod;
use bytes::Bytes;
use h2::Reason;
use h2::server::SendResponse;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use ureq::http::{Request, Response};

use crate::cookies::{CookieJar, CookieOrigin, unix_now};
use crate::{
    HttpError, HttpTransport, PreparedRequest, SendHooks, StreamEnd, TransportOptions,
    UreqTransport,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An HTTPS server for one test.
struct Server {
    port: u16,
    connections: Arc<AtomicUsize>,
}

impl Server {
    /// Serves until the test process ends. `protocols` is what it accepts in the TLS handshake.
    fn start(protocols: &[&str]) -> Result<Self, Box<dyn std::error::Error>> {
        let made = rcgen::generate_simple_self_signed(vec![String::from("127.0.0.1")])?;
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key.into())?;
        config.alpn_protocols = protocols.iter().map(|p| p.as_bytes().to_vec()).collect();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = StdListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let connections = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&connections);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::spawn(move || {
            runtime.block_on(async move {
                let Ok(listener) = TcpListener::from_std(listener) else {
                    return;
                };
                while let Ok((socket, _)) = listener.accept().await {
                    count.fetch_add(1, Ordering::Relaxed);
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(socket).await else {
                            return;
                        };
                        if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
                            serve_http2(tls).await;
                        } else {
                            serve_http1(tls).await;
                        }
                    });
                }
            });
        });
        Ok(Self { port, connections })
    }

    fn url(&self, path: &str) -> String {
        format!("https://127.0.0.1:{}{path}", self.port)
    }
}

async fn serve_http1<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(mut stream: S) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read_u8().await {
            Ok(byte) => head.push(byte),
            Err(_) => return,
        }
    }
    let _ = stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nold")
        .await;
    let _ = stream.shutdown().await;
}

async fn serve_http2<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(stream: S) {
    let Ok(mut connection) = h2::server::handshake(stream).await else {
        return;
    };
    while let Some(Ok((request, answer))) = connection.accept().await {
        if request.uri().path() == "/bye" {
            connection.graceful_shutdown();
        }
        tokio::spawn(async move {
            let _ = respond(request, answer).await;
        });
    }
}

async fn send_all(stream: &mut h2::SendStream<Bytes>, mut data: Bytes) -> Result<(), h2::Error> {
    while !data.is_empty() {
        stream.reserve_capacity(data.len());
        let room = std::future::poll_fn(|cx| stream.poll_capacity(cx)).await;
        let Some(room) = room.transpose()? else {
            return Ok(());
        };
        stream.send_data(data.split_to(room.min(data.len())), false)?;
    }
    stream.send_data(Bytes::new(), true)
}

async fn respond(
    request: Request<h2::RecvStream>,
    mut answer: SendResponse<Bytes>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (head, mut body) = request.into_parts();
    let path = head.uri.path().to_string();
    let ok = Response::builder().status(200);
    match path.as_str() {
        "/echo" => {
            let mut data = Vec::new();
            while let Some(chunk) = body.data().await {
                let chunk = chunk?;
                body.flow_control().release_capacity(chunk.len())?;
                data.extend_from_slice(&chunk);
            }
            let mut stream = answer.send_response(ok.body(())?, false)?;
            send_all(&mut stream, data.into()).await?;
        }
        // The server answers without reading the body.
        "/early" => {
            let mut stream = answer.send_response(ok.body(())?, false)?;
            send_all(&mut stream, Bytes::from_static(b"no thanks")).await?;
        }
        "/head" => {
            let mut lines = vec![format!(
                "{} {}",
                head.method,
                head.uri.authority().map_or("", |a| a.as_str())
            )];
            for (name, value) in &head.headers {
                lines.push(format!("{name}: {}", value.to_str()?));
            }
            let mut stream = answer.send_response(ok.body(())?, false)?;
            send_all(&mut stream, lines.join("\n").into()).await?;
        }
        "/gzip" => {
            let mut pack =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            pack.write_all(b"unpacked")?;
            let ok = ok.header("content-encoding", "gzip");
            let mut stream = answer.send_response(ok.body(())?, false)?;
            send_all(&mut stream, pack.finish()?.into()).await?;
        }
        "/big" => {
            let mut stream = answer.send_response(ok.body(())?, false)?;
            send_all(&mut stream, vec![b'x'; 3 * 1024 * 1024].into()).await?;
        }
        "/login" => {
            let moved = Response::builder()
                .status(302)
                .header("location", "/head")
                .header("set-cookie", "sid=1; Secure; Path=/");
            answer.send_response(moved.body(())?, true)?;
        }
        "/old" => answer.send_reset(Reason::HTTP_1_1_REQUIRED),
        "/broken" => {
            let mut stream = answer.send_response(ok.body(())?, false)?;
            stream.send_data(Bytes::from_static(b"half"), false)?;
            stream.send_reset(Reason::INTERNAL_ERROR);
        }
        "/stall" => {
            let mut stream = answer.send_response(ok.body(())?, false)?;
            stream.send_data(Bytes::from_static(b"half"), false)?;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        "/events" => {
            let ok = ok.header("content-type", "text/event-stream");
            let mut stream = answer.send_response(ok.body(())?, false)?;
            for n in 1..=3 {
                stream.send_data(format!("data: {n}\n\n").into(), false)?;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        "/silent" => tokio::time::sleep(Duration::from_secs(60)).await,
        _ => {
            answer.send_response(ok.body(())?, true)?;
        }
    }
    Ok(())
}

fn transport(change: impl FnOnce(&mut TransportOptions)) -> UreqTransport {
    let mut options = TransportOptions {
        verify_tls: false,
        ..TransportOptions::default()
    };
    change(&mut options);
    UreqTransport::new(options)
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

#[test]
fn a_server_that_offers_http2_gets_it() -> TestResult {
    let server = Server::start(&["h2", "http/1.1"])?;
    let transport = transport(|_| {});
    let mut request = get(server.url("/head?x=1"));
    request.headers = [
        ("X-Own", "a"),
        ("x-own", "b"),
        ("Connection", "close"),
        ("Transfer-Encoding", "chunked"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .to_vec();
    let answer = transport.send(&request)?;
    assert_eq!(
        (answer.status, answer.http_version.as_str()),
        (200, "HTTP/2.0")
    );
    assert_eq!(answer.protocol(), "HTTP/2");
    let mut lines: Vec<&str> = answer.body.lines().collect();
    lines[1..].sort_unstable();
    assert_eq!(
        lines,
        [
            format!("GET 127.0.0.1:{}", server.port).as_str(),
            "accept-encoding: gzip, br",
            "accept: */*",
            concat!("user-agent: APICraft/", env!("CARGO_PKG_VERSION")),
            "x-own: a",
            "x-own: b",
        ]
    );
    let unpacked = transport.send(&get(server.url("/gzip")))?;
    assert_eq!(unpacked.body, "unpacked");
    assert_eq!(unpacked.header("content-encoding"), None);
    Ok(())
}

#[test]
fn other_servers_get_http1() -> TestResult {
    for protocols in [&["http/1.1"][..], &[]] {
        let server = Server::start(protocols)?;
        let answer = transport(|_| {}).send(&get(server.url("/")))?;
        assert_eq!(
            (answer.http_version.as_str(), answer.body.as_str()),
            ("HTTP/1.1", "old")
        );
    }
    Ok(())
}

#[test]
fn login_and_host_are_sent_as_over_http1() -> TestResult {
    let server = Server::start(&["h2"])?;
    let mut request = get(format!("https://me:pw@127.0.0.1:{}/head", server.port));
    request
        .headers
        .push((String::from("Host"), String::from("api.test")));
    let body = transport(|_| {}).send(&request)?.body;
    assert!(body.starts_with("GET api.test\n"), "{body}");
    assert!(body.contains("authorization: Basic bWU6cHc="), "{body}");
    Ok(())
}

#[test]
fn large_bodies_pass_both_ways() -> TestResult {
    let server = Server::start(&["h2"])?;
    let transport = transport(|_| {});
    let body: Vec<u8> = (0..3_000_000u32)
        .map(|i| b'a' + u8::try_from(i % 23).unwrap_or(0))
        .collect();
    let request = PreparedRequest {
        method: HttpMethod::Post,
        body,
        ..get(server.url("/echo"))
    };
    let answer = transport.send(&request)?;
    assert!(
        answer.body.as_bytes() == request.body,
        "{}",
        answer.body_bytes
    );
    // An answer that comes before the body is through.
    let early = PreparedRequest {
        url: server.url("/early"),
        ..request
    };
    assert_eq!(transport.send(&early)?.body, "no thanks");
    Ok(())
}

#[test]
fn connections_are_used_again_while_they_are_open() -> TestResult {
    let server = Server::start(&["h2"])?;
    let transport = transport(|_| {});
    for _ in 0..3 {
        assert_eq!(transport.send(&get(server.url("/")))?.status, 200);
        // What the server still says about the connection arrives.
        std::thread::sleep(Duration::from_millis(50));
    }
    let used = server.connections.load(Ordering::Relaxed);
    assert!(used < 3, "{used}");
    // The server closes this one after its answer.
    assert_eq!(transport.send(&get(server.url("/bye")))?.status, 200);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(transport.send(&get(server.url("/")))?.status, 200);
    Ok(())
}

#[test]
fn a_request_the_server_wants_over_http1_goes_out_again() -> TestResult {
    let server = Server::start(&["h2", "http/1.1"])?;
    let transport = transport(|_| {});
    for _ in 0..2 {
        let answer = transport.send(&get(server.url("/old")))?;
        assert_eq!(
            (answer.http_version.as_str(), answer.body.as_str()),
            ("HTTP/1.1", "old")
        );
    }
    // The second time it was not asked over HTTP/2 any more.
    assert_eq!(server.connections.load(Ordering::Relaxed), 3);
    Ok(())
}

#[derive(Default)]
struct Hooks {
    jar: Mutex<CookieJar>,
    refuse: bool,
}

impl SendHooks for Hooks {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        if self.refuse {
            return Err(String::from("no"));
        }
        Ok(())
    }

    fn cookie_header(&self, origin: &CookieOrigin) -> Option<String> {
        let jar = self.jar.lock().ok()?;
        let pairs = jar.matching(origin, unix_now());
        let pairs: Vec<String> = pairs
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]) {
        if let Ok(mut jar) = self.jar.lock() {
            for header in set_cookie {
                jar.store(origin, header, unix_now());
            }
        }
    }
}

#[test]
fn cookies_and_redirects_go_through_the_hooks() -> TestResult {
    let server = Server::start(&["h2"])?;
    let transport = transport(|_| {});
    let hooks = Hooks::default();
    let answer = transport.send_with(&get(server.url("/login")), &hooks)?;
    assert_eq!(answer.final_url, server.url("/head"));
    assert!(answer.body.contains("cookie: sid=1"), "{}", answer.body);

    let strict = Hooks {
        refuse: true,
        ..Hooks::default()
    };
    let refused = transport.send_with(&get(server.url("/login")), &strict);
    assert!(matches!(refused, Err(HttpError::Refused(_))));
    Ok(())
}

#[test]
fn limits_hold_over_http2() -> TestResult {
    let server = Server::start(&["h2"])?;
    let short = transport(|o| o.timeout = Duration::from_millis(400));
    for path in ["/silent", "/stall"] {
        let started = Instant::now();
        let error = short.send(&get(server.url(path)));
        assert!(matches!(error, Err(HttpError::Timeout(_))), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
    let small = transport(|o| o.max_body_bytes = 1000);
    let error = small.send(&get(server.url("/big")));
    assert!(error.is_err_and(|e| e.to_string().contains("1000")));
    let broken = transport(|_| {}).send(&get(server.url("/broken")));
    assert!(
        matches!(broken, Err(HttpError::InvalidResponse(_))),
        "{broken:?}"
    );
    Ok(())
}

#[test]
fn server_sent_events_come_over_http2_as_well() -> TestResult {
    let server = Server::start(&["h2"])?;
    let short = transport(|o| o.timeout = Duration::from_millis(500));
    let answer = short.send(&get(server.url("/events")))?;
    assert_eq!(answer.body, "data: 1\n\ndata: 2\n\ndata: 3\n\n");
    let stream = answer.stream.ok_or("no stream")?;
    assert_eq!((stream.count, stream.end), (3, StreamEnd::TimeLimit));
    Ok(())
}

#[test]
fn certificates_are_checked() -> TestResult {
    let server = Server::start(&["h2"])?;
    let error = transport(|o| o.verify_tls = true).send(&get(server.url("/")));
    assert!(error.is_err());
    Ok(())
}

/// A proxy that opens one tunnel, and returns the line that asked for it.
fn proxy() -> std::io::Result<(u16, std::thread::JoinHandle<std::io::Result<String>>)> {
    let listener = StdListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let serve = std::thread::spawn(move || {
        let (mut client, _) = listener.accept()?;
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            client.read_exact(&mut byte)?;
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let line = head.lines().next().unwrap_or_default().to_string();
        let target = line.split(' ').nth(1).unwrap_or_default().to_string();
        let mut server = std::net::TcpStream::connect(target)?;
        client.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
        let (mut from, mut to) = (server.try_clone()?, client.try_clone()?);
        std::thread::spawn(move || std::io::copy(&mut from, &mut to));
        std::thread::spawn(move || std::io::copy(&mut client, &mut server));
        Ok(line)
    });
    Ok((port, serve))
}

#[test]
fn http2_works_through_a_proxy() -> TestResult {
    let server = Server::start(&["h2"])?;
    let (port, tunnel) = proxy()?;
    let transport = UreqTransport::with_proxy(
        TransportOptions {
            verify_tls: false,
            ..TransportOptions::default()
        },
        Some(ureq::Proxy::new(&format!("http://127.0.0.1:{port}"))?),
    );
    let answer = transport.send(&get(server.url("/head")))?;
    assert_eq!(answer.http_version, "HTTP/2.0");
    let line = tunnel.join().map_err(|_| "proxy")??;
    assert_eq!(line, format!("CONNECT 127.0.0.1:{} HTTP/1.1", server.port));
    Ok(())
}
