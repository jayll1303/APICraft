//! WebSockets against servers in the test process, on loopback addresses alone.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apicraft_core::HttpMethod;
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

use crate::{
    CookieOrigin, HttpError, HttpResponse, HttpTransport, PreparedRequest, SendHooks, SocketClose,
    SocketPlan, StreamEnd, StreamKind, StreamLimits, StreamNews, TransportOptions, UreqTransport,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LONG: Duration = Duration::from_secs(30);

fn request(url: String, messages: &[&str]) -> PreparedRequest {
    PreparedRequest {
        method: HttpMethod::Get,
        url,
        headers: Vec::new(),
        body: Vec::new(),
        socket: Some(SocketPlan {
            messages: messages.iter().map(ToString::to_string).collect(),
            ..SocketPlan::default()
        }),
    }
}

/// Hands the first connection to `answer`, and returns the address of the server.
fn serve_raw(answer: impl FnOnce(TcpStream) + Send + 'static) -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        if let Ok((socket, _)) = listener.accept() {
            answer(socket);
        }
    });
    Ok(format!("ws://127.0.0.1:{port}/live"))
}

/// Serves one WebSocket.
fn serve(answer: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> std::io::Result<String> {
    serve_raw(|socket| {
        if let Ok(socket) = tungstenite::accept(socket) {
            answer(socket);
        }
    })
}

/// Answers the head of a request with `answer` as it is.
fn serve_text(answer: impl Into<String>) -> std::io::Result<String> {
    let answer = answer.into();
    serve_raw(move |mut socket| {
        read_head(&mut socket);
        let _ = socket.write_all(answer.as_bytes());
    })
}

fn read_head(socket: &mut impl Read) -> String {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// Reads until the client is gone; returns the code it closed with.
fn drain<S: Read + Write>(mut socket: WebSocket<S>) -> Option<u16> {
    loop {
        match socket.read() {
            Ok(Message::Close(frame)) => return frame.map(|f| f.code.into()),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

#[derive(Default)]
struct Watch {
    limits: StreamLimits,
    cancel: Arc<AtomicBool>,
    news: Option<Mutex<Sender<StreamNews>>>,
    outbox: Option<Mutex<Receiver<String>>>,
    stored: Mutex<Vec<String>>,
}

impl SendHooks for Watch {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        Err(String::from("no redirect is asked about"))
    }

    fn cookie_header(&self, origin: &CookieOrigin) -> Option<String> {
        (CookieOrigin::parse("http://127.0.0.1/live").as_ref() == Some(origin))
            .then(|| String::from("sid=1"))
    }

    fn store_cookies(&self, _: &CookieOrigin, cookies: &[String]) {
        if let Ok(mut stored) = self.stored.lock() {
            stored.extend_from_slice(cookies);
        }
    }

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn stream_limits(&self) -> StreamLimits {
        self.limits
    }

    fn stream_news(&self, news: StreamNews) {
        if let Some(Ok(sender)) = self.news.as_ref().map(Mutex::lock) {
            let _ = sender.send(news);
        }
    }

    fn next_message(&self) -> Option<String> {
        self.outbox.as_ref()?.lock().ok()?.try_recv().ok()
    }
}

fn transport(timeout: Duration) -> UreqTransport {
    UreqTransport::with_proxy(
        TransportOptions {
            timeout,
            verify_tls: false,
            ..TransportOptions::default()
        },
        None,
    )
}

fn end(answer: &HttpResponse) -> Option<(usize, StreamEnd)> {
    answer
        .stream
        .filter(|s| s.kind == StreamKind::Messages)
        .map(|s| (s.count, s.end))
}

#[test]
fn messages_are_sent_and_arrive_one_by_one() -> TestResult {
    let (head_out, head_in) = channel();
    let url = serve_raw(move |socket| {
        let look = |request: &Request, mut response: Response| {
            let headers: Vec<(String, String)> = request
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("?").to_string()))
                .collect();
            let _ = head_out.send((request.uri().to_string(), headers));
            response
                .headers_mut()
                .append("set-cookie", "a=1".try_into().map_err(|_| refused())?);
            Ok(response)
        };
        let Ok(mut socket) = tungstenite::accept_hdr(socket, look) else {
            return;
        };
        // Echoes one at a time, so nothing arrives before its message was sent.
        for _ in 0..3 {
            if let Ok(message) = socket.read() {
                let _ = socket.send(message);
            }
        }
        let _ = socket.close(Some(CloseFrame {
            code: 4001.into(),
            reason: "done".into(),
        }));
        drain(socket);
    })?;
    let (news, heard) = channel();
    let (outbox, later) = channel();
    let watch = Watch {
        limits: StreamLimits {
            time: Some(LONG),
            ..StreamLimits::default()
        },
        news: Some(Mutex::new(news)),
        outbox: Some(Mutex::new(later)),
        ..Watch::default()
    };
    let mut request = request(url.clone(), &["{\"n\": 1}", "two é"]);
    request.headers = [
        ("X-Own", "1"),
        ("Connection", "close"),
        ("Sec-WebSocket-Key", "mine"),
        ("Content-Length", "5"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .to_vec();
    let sender =
        std::thread::spawn(move || (transport(LONG).send_with(&request, &watch), watch.stored));
    assert_eq!(
        heard.recv_timeout(LONG)?,
        StreamNews::Opened {
            status: 101,
            reason: String::from("Switching Protocols"),
            protocol: String::from("HTTP/1.1")
        }
    );
    let mut seen = Vec::new();
    while seen.len() < 4 {
        if let StreamNews::Message(m) = heard.recv_timeout(LONG)? {
            seen.push((m.sent, m.text));
        }
    }
    // Written by hand while the socket is open.
    outbox.send(String::from("three"))?;
    while seen.len() < 6 {
        if let StreamNews::Message(m) = heard.recv_timeout(LONG)? {
            seen.push((m.sent, m.text));
        }
    }
    for text in ["{\"n\": 1}", "two é", "three"] {
        for sent in [true, false] {
            assert!(seen.contains(&(sent, text.to_string())), "{seen:?}");
        }
    }
    let (answer, stored) = sender.join().map_err(|_| "sender")?;
    let answer = answer?;
    assert_eq!(end(&answer), Some((3, StreamEnd::Closed)));
    assert_eq!(answer.body, "[\n{\"n\": 1},\n\"two é\",\n\"three\"\n]");
    assert_eq!((answer.status, &answer.final_url), (101, &url));
    let close = SocketClose {
        code: 4001,
        reason: String::from("done"),
    };
    assert_eq!(answer.close, Some(close));
    assert_eq!(stored.lock().map_err(|_| "lock")?.as_slice(), ["a=1"]);

    let (path, headers) = head_in.recv_timeout(LONG)?;
    assert_eq!(path, "/live");
    let all = |name: &str| -> Vec<&str> {
        let same = headers.iter().filter(|(k, _)| k == name);
        same.map(|(_, v)| v.as_str()).collect()
    };
    assert_eq!(all("x-own"), ["1"]);
    assert_eq!(all("cookie"), ["sid=1"]);
    assert_eq!(all("connection"), ["Upgrade"]);
    assert_eq!(
        all("host"),
        [url.trim_start_matches("ws://").trim_end_matches("/live")]
    );
    assert!(all("content-length").is_empty());
    assert!(all("sec-websocket-key").len() == 1 && all("sec-websocket-key") != ["mine"]);
    assert!(all("user-agent")[0].starts_with("APICraft/"));
    Ok(())
}

fn refused() -> ErrorResponse {
    ErrorResponse::new(None)
}

#[test]
fn an_endless_socket_stops_at_each_limit_and_says_goodbye() -> TestResult {
    let limits = |change: fn(&mut StreamLimits)| {
        let mut limits = StreamLimits {
            time: Some(LONG),
            ..StreamLimits::default()
        };
        change(&mut limits);
        limits
    };
    for (limits, why) in [
        (limits(|l| l.count = 250), StreamEnd::CountLimit),
        (limits(|l| l.bytes = 5000), StreamEnd::SizeLimit),
        (
            limits(|l| l.time = Some(Duration::from_millis(1))),
            StreamEnd::TimeLimit,
        ),
    ] {
        let url = serve(
            |mut socket| {
                while socket.send(Message::text("0123456789")).is_ok() {}
            },
        )?;
        let (news, heard) = channel();
        let watch = Watch {
            limits,
            news: Some(Mutex::new(news)),
            ..Watch::default()
        };
        let started = Instant::now();
        let answer = transport(LONG).send_with(&request(url, &[]), &watch)?;
        assert!(started.elapsed() < Duration::from_secs(10));
        let (count, end) = end(&answer).ok_or("no stream")?;
        assert_eq!(end, why);
        assert!(count <= limits.count && answer.body.len() <= 5002 || end != StreamEnd::SizeLimit);
        drop(watch);
        assert_eq!(heard.iter().count(), count + 1);
        let messages: Vec<String> = serde_json::from_str(&answer.body)?;
        assert_eq!(messages.len(), count);
    }
    // One message that alone is over the limit is not taken in.
    let url = serve(|mut socket| {
        let _ = socket.send(Message::text("x".repeat(100_000)));
        drain(socket);
    })?;
    let watch = Watch {
        limits: limits(|l| l.bytes = 5000),
        ..Watch::default()
    };
    let answer = transport(LONG).send_with(&request(url, &[]), &watch)?;
    assert_eq!(end(&answer), Some((0, StreamEnd::SizeLimit)));

    let (code_out, code_in) = channel();
    let url = serve(move |socket| {
        let _ = code_out.send(drain(socket));
    })?;
    // Without a limit of its own, a socket gets the time of a request.
    let answer = transport(Duration::from_millis(300)).send(&request(url, &["x"]))?;
    assert_eq!(end(&answer), Some((0, StreamEnd::TimeLimit)));
    assert_eq!(answer.body, "[]");
    assert_eq!(code_in.recv_timeout(LONG)?, Some(1000));
    Ok(())
}

#[test]
fn a_socket_can_be_cancelled_at_any_time() -> TestResult {
    let silent = serve_raw(|_socket| std::thread::sleep(LONG))?;
    let quiet = serve(|socket| {
        drain(socket);
    })?;
    let flood = serve(|mut socket| while socket.send(Message::text("0123456789")).is_ok() {})?;
    for (url, opens) in [(silent, false), (quiet, true), (flood, true)] {
        let watch = Watch {
            limits: StreamLimits {
                time: Some(LONG),
                count: usize::MAX,
                ..StreamLimits::default()
            },
            ..Watch::default()
        };
        let cancel = Arc::clone(&watch.cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let answer = transport(LONG).send_with(&request(url, &[]), &watch);
        assert!(started.elapsed() < Duration::from_secs(10));
        match answer {
            Ok(answer) => {
                let end = end(&answer).map(|(_, end)| end);
                assert!(opens && end == Some(StreamEnd::Cancelled), "{end:?}");
            }
            Err(e) => assert!(!opens && matches!(e, HttpError::Cancelled), "{e}"),
        }
    }
    Ok(())
}

#[test]
fn a_broken_socket_keeps_what_arrived() -> TestResult {
    let url = serve(|mut socket| {
        let _ = socket.send(Message::text("1"));
        let _ = socket.send(Message::binary(vec![0xff, 0]));
        let _ = socket.send(Message::binary(b"text".to_vec()));
    })?;
    let answer = transport(LONG).send(&request(url, &[]))?;
    assert_eq!(end(&answer), Some((3, StreamEnd::Broken)));
    assert_eq!(
        answer.body,
        "[\n1,\n\"(2 bytes of binary data)\",\n\"text\"\n]"
    );
    assert_eq!(answer.close, None);
    Ok(())
}

#[test]
fn an_answer_that_opens_no_socket_is_shown() -> TestResult {
    let chunked = "HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\nSet-Cookie: a=1\r\n\
                   \r\n3\r\nlog\r\n4;x=y\r\n in!\r\n0\r\n\r\n";
    for (answer, status, body) in [
        (chunked, 401, "log in!"),
        (
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\n\r\nnoXX",
            400,
            "no",
        ),
        ("HTTP/1.1 200 OK\r\n\r\nto the end", 200, "to the end"),
        // A redirect is an answer like any other: nobody is asked, and nothing is followed.
        (
            "HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n",
            302,
            "",
        ),
    ] {
        let watch = Watch::default();
        let got = transport(LONG).send_with(&request(serve_text(answer)?, &["x"]), &watch)?;
        assert_eq!((got.status, got.body.as_str()), (status, body));
        assert_eq!((got.stream, got.close), (None, None));
        let stored = watch.stored.lock().map_err(|_| "lock")?.len();
        assert_eq!(stored, usize::from(status == 401));
    }
    for (answer, why) in [
        ("", "without an answer"),
        ("nonsense\r\n\r\n", "invalid HTTP response"),
        (
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 9\r\n\r\nhalf",
            "incomplete",
        ),
        (
            "HTTP/1.1 101 X\r\nUpgrade: h2c\r\nConnection: upgrade\r\n\r\n",
            "other than a WebSocket",
        ),
        (
            "HTTP/1.1 101 X\r\nUpgrade: websocket\r\nConnection: upgrade\r\n\
             Sec-WebSocket-Accept: AAAA\r\n\r\n",
            "Sec-WebSocket-Accept",
        ),
    ] {
        let got = transport(LONG).send(&request(serve_text(answer)?, &[]));
        assert!(got.is_err_and(|e| e.to_string().contains(why)), "{why}");
    }
    let endless = serve_raw(|mut socket| {
        read_head(&mut socket);
        let _ = socket.write_all(b"HTTP/1.1 500 X\r\n\r\n");
        while socket.write_all(&[b'x'; 4096]).is_ok() {}
    })?;
    let small = UreqTransport::with_proxy(
        TransportOptions {
            max_body_bytes: 10_000,
            ..TransportOptions::default()
        },
        None,
    );
    assert!(small.send(&request(endless, &[])).is_err());
    Ok(())
}

#[test]
fn opening_has_a_time_of_its_own() -> TestResult {
    let mut request = request(serve_raw(|_socket| std::thread::sleep(LONG))?, &[]);
    if let Some(plan) = &mut request.socket {
        plan.connect_time = Some(Duration::from_millis(200));
    }
    let started = Instant::now();
    let got = transport(LONG).send(&request);
    assert!(got.is_err_and(|e| matches!(e, HttpError::Timeout(_))));
    assert!(started.elapsed() < Duration::from_secs(10));
    Ok(())
}

#[test]
fn a_ping_keeps_the_socket_alive() -> TestResult {
    let (pings, heard) = channel();
    let url = serve(move |mut socket| {
        // A ping of the server is answered as well.
        let _ = socket.send(Message::Ping(tungstenite::Bytes::from_static(b"p")));
        while let Ok(message) = socket.read() {
            if message.is_ping() || message.is_pong() {
                let _ = pings.send(message);
            }
        }
    })?;
    let mut request = request(url, &[]);
    if let Some(plan) = &mut request.socket {
        plan.keep_alive = Some(Duration::from_millis(100));
    }
    let answer = transport(Duration::from_millis(900)).send(&request)?;
    assert_eq!(end(&answer), Some((0, StreamEnd::TimeLimit)));
    let seen: Vec<Message> = heard.iter().collect();
    assert!(seen.iter().filter(|m| m.is_ping()).count() >= 2);
    assert_eq!(seen.iter().filter(|m| m.is_pong()).count(), 1);
    Ok(())
}

#[test]
fn a_socket_inside_tls_is_not_offered_http2() -> TestResult {
    let made = rcgen::generate_simple_self_signed(vec![String::from("127.0.0.1")])?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key.into())?;
    // Would choose HTTP/2 if it could.
    config.alpn_protocols = vec![b"h2".to_vec()];
    let config = Arc::new(config);
    let url = serve_raw(move |socket| {
        let Ok(conn) = rustls::ServerConnection::new(config) else {
            return;
        };
        if let Ok(mut socket) = tungstenite::accept(rustls::StreamOwned::new(conn, socket)) {
            // Cut into many TLS records.
            let _ = socket.send(Message::text("y".repeat(100_000)));
            if let Ok(message) = socket.read() {
                let _ = socket.send(message);
            }
            let _ = socket.close(None);
            drain(socket);
        }
    })?;
    let url = url.replace("ws://", "wss://");
    let answer = transport(LONG).send(&request(url.clone(), &["hello"]))?;
    assert_eq!(end(&answer), Some((2, StreamEnd::Closed)));
    assert!(answer.body.ends_with("y\",\n\"hello\"\n]"));
    assert_eq!(answer.final_url, url);
    assert_eq!(answer.close.map(|c| c.code), Some(1005));
    Ok(())
}

#[test]
fn a_proxy_passes_a_socket_on() -> TestResult {
    let target = serve(|mut socket| {
        let _ = socket.send(Message::text("through"));
        let _ = socket.close(None);
        drain(socket);
    })?;
    let (asked, heard) = channel();
    let proxy = serve_raw(move |mut client| {
        let head = read_head(&mut client);
        let line = head.lines().next().unwrap_or_default().to_string();
        let to = line.split(' ').nth(1).unwrap_or_default().to_string();
        let _ = asked.send(line);
        let (Ok(mut server), Ok(mut back)) = (TcpStream::connect(to), client.try_clone()) else {
            return;
        };
        let _ = client.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        let Ok(mut from) = server.try_clone() else {
            return;
        };
        std::thread::spawn(move || std::io::copy(&mut from, &mut back));
        let _ = std::io::copy(&mut client, &mut server);
    })?;
    let proxy = proxy.replace("ws://", "http://").replace("/live", "");
    let transport =
        UreqTransport::with_proxy(TransportOptions::default(), Some(ureq::Proxy::new(&proxy)?));
    let answer = transport.send(&request(target, &[]))?;
    assert_eq!(answer.body, "[\n\"through\"\n]");
    assert!(heard.recv_timeout(LONG)?.starts_with("CONNECT 127.0.0.1:"));
    Ok(())
}

#[test]
fn a_header_cannot_smuggle_in_another() -> TestResult {
    for (name, value) in [("X-A", "1\r\nX-B: 2"), ("X-A: 1\r\nX-B", "2")] {
        let mut request = request(serve_text("")?, &[]);
        request.headers = vec![(name.to_string(), value.to_string())];
        let got = transport(LONG).send(&request);
        assert!(got.is_err_and(|e| e.to_string().contains("cannot be sent")));
    }
    Ok(())
}
