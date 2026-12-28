//! Streams, limits and cancelling, against a server in the test process.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apicraft_core::HttpMethod;

use crate::{
    CookieOrigin, HttpError, HttpTransport, PreparedRequest, SendHooks, StreamEnd, StreamLimits,
    StreamNews, TransportOptions, UreqTransport,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Serves one connection with `answer`, after the head of its request.
fn serve(answer: impl FnOnce(&mut TcpStream) + Send + 'static) -> std::io::Result<PreparedRequest> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            answer(&mut socket);
        }
    });
    Ok(PreparedRequest {
        method: HttpMethod::Get,
        url: format!("http://127.0.0.1:{port}/"),
        headers: Vec::new(),
        body: Vec::new(),
        socket: None,
    })
}

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                    Transfer-Encoding: chunked\r\n\r\n";

fn chunk(socket: &mut TcpStream, text: &str) -> bool {
    write!(socket, "{:x}\r\n{text}\r\n", text.len()).is_ok() && socket.flush().is_ok()
}

struct Watch {
    limits: StreamLimits,
    cancel: Arc<AtomicBool>,
    news: Mutex<Sender<StreamNews>>,
}

impl Watch {
    fn new(limits: StreamLimits) -> (Self, Receiver<StreamNews>) {
        let (news, heard) = channel();
        let watch = Self {
            limits,
            cancel: Arc::default(),
            news: Mutex::new(news),
        };
        (watch, heard)
    }
}

impl SendHooks for Watch {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        Ok(())
    }

    fn cookie_header(&self, _: &CookieOrigin) -> Option<String> {
        None
    }

    fn store_cookies(&self, _: &CookieOrigin, _: &[String]) {}

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn stream_limits(&self) -> StreamLimits {
        self.limits
    }

    fn stream_news(&self, news: StreamNews) {
        if let Ok(sender) = self.news.lock() {
            let _ = sender.send(news);
        }
    }
}

fn transport(timeout: Duration) -> UreqTransport {
    UreqTransport::new(TransportOptions {
        timeout,
        ..TransportOptions::default()
    })
}

const LONG: Duration = Duration::from_secs(30);

fn data(news: Result<StreamNews, std::sync::mpsc::RecvTimeoutError>) -> Option<String> {
    match news {
        Ok(StreamNews::Event(event)) => Some(event.data),
        _ => None,
    }
}

#[test]
fn events_arrive_one_by_one_and_outlast_the_request_timeout() -> TestResult {
    let (go, wait) = channel::<()>();
    let request = serve(move |socket| {
        let _ = socket.write_all(HEAD.as_bytes());
        // Cut inside a field name, inside a character, and between the line ends.
        let bytes = "data: é1\r\n\r\nda".as_bytes();
        for part in [&bytes[..7], &bytes[7..11], &bytes[11..]] {
            let _ = write!(socket, "{:x}\r\n", part.len());
            let _ = socket.write_all(part);
            let _ = socket.write_all(b"\r\n");
        }
        // Nothing more is sent before the first event was seen.
        if wait.recv_timeout(LONG).is_ok() {
            std::thread::sleep(Duration::from_millis(700));
            chunk(socket, "ta: 2\n\n");
            let _ = socket.write_all(b"0\r\n\r\n");
        }
    })?;
    let limits = StreamLimits {
        time: Some(LONG),
        ..StreamLimits::default()
    };
    let (watch, heard) = Watch::new(limits);
    let sender = std::thread::spawn(move || {
        transport(Duration::from_millis(500)).send_with(&request, &watch)
    });
    assert_eq!(
        heard.recv_timeout(LONG)?,
        StreamNews::Opened {
            status: 200,
            reason: String::from("OK"),
            protocol: String::from("HTTP/1.1")
        }
    );
    assert_eq!(data(heard.recv_timeout(LONG)).as_deref(), Some("é1"));
    go.send(())?;
    assert_eq!(data(heard.recv_timeout(LONG)).as_deref(), Some("2"));
    let answer = sender.join().map_err(|_| "sender")??;
    assert_eq!(answer.body, "data: é1\r\n\r\ndata: 2\n\n");
    let stream = answer.stream.ok_or("no stream")?;
    assert_eq!((stream.count, stream.end), (2, StreamEnd::Closed));
    Ok(())
}

/// Sends the same event as fast as it can until the connection closes.
fn flood(socket: &mut TcpStream) {
    let _ = socket.write_all(HEAD.as_bytes());
    let many = "data: 0123456789\n\n".repeat(100);
    while chunk(socket, &many) {}
}

#[test]
fn an_endless_stream_stops_at_each_limit() -> TestResult {
    let limits = |change: fn(&mut StreamLimits)| {
        let mut limits = StreamLimits::default();
        change(&mut limits);
        limits
    };
    for (limits, end) in [
        (limits(|l| l.count = 250), StreamEnd::CountLimit),
        (limits(|l| l.bytes = 5000), StreamEnd::SizeLimit),
        (
            limits(|l| {
                l.time = Some(Duration::from_millis(1));
            }),
            StreamEnd::TimeLimit,
        ),
    ] {
        let (watch, heard) = Watch::new(limits);
        let answer = transport(LONG).send_with(&serve(flood)?, &watch)?;
        let stream = answer.stream.ok_or("no stream")?;
        assert_eq!(stream.end, end);
        assert!(stream.count <= limits.count);
        assert!(u64::try_from(answer.body.len())? <= limits.bytes);
        drop(watch);
        assert_eq!(heard.iter().count(), stream.count + 1);
        if end == StreamEnd::CountLimit {
            // Nothing after the last event that counts.
            assert_eq!(answer.body, "data: 0123456789\n\n".repeat(250));
        }
    }
    Ok(())
}

#[test]
fn a_quiet_stream_stops_in_time() -> TestResult {
    let request = serve(|socket| {
        let _ = socket.write_all(HEAD.as_bytes());
        chunk(socket, "data: 1\n\n");
        std::thread::sleep(LONG);
    })?;
    let started = Instant::now();
    // Without a limit of its own, a stream gets the time of a request.
    let answer = transport(Duration::from_millis(300)).send(&request)?;
    let stream = answer.stream.ok_or("no stream")?;
    assert_eq!((stream.count, stream.end), (1, StreamEnd::TimeLimit));
    assert!(started.elapsed() < Duration::from_secs(10));
    Ok(())
}

#[test]
fn a_broken_stream_keeps_what_arrived() -> TestResult {
    let request = serve(|socket| {
        let _ = socket.write_all(HEAD.as_bytes());
        chunk(socket, "data: 1\n\ndata: 2");
    })?;
    let answer = transport(LONG).send(&request)?;
    let stream = answer.stream.ok_or("no stream")?;
    assert_eq!((stream.count, stream.end), (1, StreamEnd::Broken));
    Ok(())
}

#[test]
fn a_request_can_be_cancelled_at_any_time() -> TestResult {
    let silent = |_: &mut TcpStream| std::thread::sleep(LONG);
    let quiet = |socket: &mut TcpStream| {
        let _ = socket.write_all(HEAD.as_bytes());
        std::thread::sleep(LONG);
    };
    // Without a length, the end of the connection is the end of the body.
    let no_length = |socket: &mut TcpStream| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
        std::thread::sleep(LONG);
    };
    let ordinary = |socket: &mut TcpStream| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\n\r\nhalf");
        std::thread::sleep(LONG);
    };
    for (request, streams) in [
        (serve(no_length)?, true),
        (serve(ordinary)?, false),
        (serve(silent)?, false),
        (serve(quiet)?, true),
        (serve(flood)?, true),
    ] {
        let (watch, _heard) = Watch::new(StreamLimits {
            time: Some(LONG),
            ..StreamLimits::default()
        });
        let cancel = Arc::clone(&watch.cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let answer = transport(LONG).send_with(&request, &watch);
        assert!(started.elapsed() < Duration::from_secs(10));
        match answer {
            Ok(answer) => {
                let end = answer.stream.map(|s| s.end);
                // A flood may reach the count limit first.
                assert!(
                    streams && matches!(end, Some(StreamEnd::Cancelled | StreamEnd::CountLimit)),
                    "{end:?}"
                );
            }
            Err(e) => assert!(!streams && matches!(e, HttpError::Cancelled), "{e}"),
        }
    }
    Ok(())
}

#[test]
fn an_ordinary_response_keeps_the_request_timeout() -> TestResult {
    let request = serve(|socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf");
        std::thread::sleep(LONG);
    })?;
    let started = Instant::now();
    let error = transport(Duration::from_millis(300)).send(&request);
    assert!(
        error.is_err_and(|e| e.to_string() == "request timed out (global)"),
        "timeout"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    Ok(())
}
