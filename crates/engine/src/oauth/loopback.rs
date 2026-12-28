//! The address on this computer that the browser returns to after a sign-in.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use apicraft_http::{LoopbackUrl, error_text, target_parts};

/// The longest request head read.
const MAX_HEAD: usize = 16 * 1024;
/// How long one connection may take. Browsers open some that they never use.
const CONNECTION_WAIT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 16;
const POLL: Duration = Duration::from_millis(25);
/// How many free ports are tried until one is free for IPv4 and IPv6.
const PORT_TRIES: usize = 20;

/// Listens on 127.0.0.1, and for `localhost` on ::1 too, so no other computer can reach it.
pub(super) struct Loopback {
    listeners: Vec<TcpListener>,
    path: String,
    address: String,
}

/// What a request to the address brought.
enum Answer {
    Code(String),
    /// The error and its description, as the server wrote them.
    Refused(String, Option<String>),
    /// Neither a code nor an error.
    Nothing,
    Other(&'static str, &'static str),
}

fn listen(address: IpAddr, port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind((address, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Listeners for `host` that share a port: `port`, or any free one. A browser may take either
/// address of `localhost`, and must not end up at another program there.
fn listen_on(host: &str, port: Option<u16>) -> std::io::Result<(Vec<TcpListener>, u16)> {
    let mut tries = 0;
    loop {
        let v4 = listen(Ipv4Addr::LOCALHOST.into(), port.unwrap_or(0))?;
        let bound = v4.local_addr()?.port();
        if host != "localhost" {
            return Ok((vec![v4], bound));
        }
        match listen(Ipv6Addr::LOCALHOST.into(), bound) {
            Ok(v6) => return Ok((vec![v4, v6], bound)),
            Err(e) if matches!(e.kind(), ErrorKind::AddrInUse | ErrorKind::PermissionDenied) => {
                tries += 1;
                if port.is_some() || tries >= PORT_TRIES {
                    return Err(e);
                }
            }
            // This computer has no IPv6.
            Err(_) => return Ok((vec![v4], bound)),
        }
    }
}

impl Loopback {
    /// Listens where `callback` says; on any free port when it is empty or has none.
    pub fn bind(callback: &str) -> Result<Self, String> {
        let callback = if callback.is_empty() {
            "http://127.0.0.1/callback"
        } else {
            callback
        };
        let url = LoopbackUrl::parse(callback).ok_or_else(|| {
            format!(
                "OAuth 2: the callback URL '{callback}' is not on this computer. Use one such as \
                 http://127.0.0.1:8765/callback and allow it at the authorization server"
            )
        })?;
        let (listeners, port) = listen_on(&url.host, url.port)
            .map_err(|e| format!("OAuth 2: cannot listen at {callback}: {e}"))?;
        let address = match url.port {
            // As written: the server compares it with the one it knows.
            Some(_) => callback.to_string(),
            None => format!("http://{}:{port}{}", url.host, url.path),
        };
        Ok(Self {
            listeners,
            path: url.path,
            address,
        })
    }

    /// The redirect URI for the authorization server.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Waits for the code of the sign-in that was started with `state`. Anything else that
    /// arrives is answered and ignored. `clean` takes the secrets out of what the server says.
    pub fn wait(
        &self,
        state: &str,
        timeout: Duration,
        cancelled: &AtomicBool,
        clean: impl Fn(&str) -> String,
    ) -> Result<String, String> {
        let started = Instant::now();
        let open = Arc::new(AtomicUsize::new(0));
        let (found, answers) = channel();
        loop {
            if let Ok(answer) = answers.try_recv() {
                return match answer {
                    Answer::Code(code) => Ok(code),
                    Answer::Refused(error, description) => Err(format!(
                        "the authorization server refused the sign-in: {}",
                        // Cleaned first: half a secret would not be recognised.
                        error_text(&clean(&error), description.map(|d| clean(&d)).as_deref())
                    )),
                    Answer::Nothing | Answer::Other(..) => Err(String::from(
                        "the authorization server sent the browser back without a code",
                    )),
                };
            }
            if cancelled.load(Ordering::SeqCst) {
                return Err(String::from("the sign-in was cancelled"));
            }
            if started.elapsed() >= timeout {
                return Err(format!(
                    "nobody signed in within {} minutes",
                    timeout.as_secs() / 60
                ));
            }
            let mut idle = true;
            // A connection that was given up before it was taken is an error, like none at all.
            for (stream, _) in self.listeners.iter().filter_map(|l| l.accept().ok()) {
                idle = false;
                if open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    continue;
                }
                let (path, state) = (self.path.clone(), state.to_string());
                let (found, open) = (found.clone(), Arc::clone(&open));
                open.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    serve(stream, &path, &state, &found);
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
            if idle {
                std::thread::sleep(POLL);
            }
        }
    }
}

fn serve(mut stream: TcpStream, path: &str, state: &str, found: &Sender<Answer>) {
    let Some(head) = read_head(&mut stream) else {
        return;
    };
    let answer = answer(&head, path, state);
    let (status, text) = match &answer {
        Answer::Code(_) => (
            "200 OK",
            "APICraft has the answer. You can close this page.",
        ),
        Answer::Refused(..) | Answer::Nothing => (
            "200 OK",
            "The sign-in did not work. APICraft shows why. You can close this page.",
        ),
        Answer::Other(status, text) => (*status, *text),
    };
    let page =
        format!("<!doctype html><meta charset=\"utf-8\"><title>APICraft</title><p>{text}</p>\n");
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.flush();
    if !matches!(answer, Answer::Other(..)) {
        let _ = found.send(answer);
    }
}

/// The request line and headers, or none when they do not arrive.
fn read_head(stream: &mut TcpStream) -> Option<String> {
    let started = Instant::now();
    stream.set_nonblocking(false).ok()?;
    stream.set_write_timeout(Some(CONNECTION_WAIT)).ok()?;
    let mut head = Vec::new();
    let mut part = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let left = CONNECTION_WAIT.checked_sub(started.elapsed())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let n = stream.read(&mut part).ok()?;
        if n == 0 || head.len() + n > MAX_HEAD {
            return None;
        }
        head.extend_from_slice(&part[..n]);
    }
    Some(String::from_utf8_lossy(&head).into_owned())
}

fn answer(head: &str, path: &str, state: &str) -> Answer {
    let mut line = head.lines().next().unwrap_or_default().split(' ');
    let (method, target) = (line.next(), line.next().unwrap_or_default());
    let (asked, params) = target_parts(target);
    if method != Some("GET") || asked != path {
        return Answer::Other("404 Not Found", "There is nothing here.");
    }
    let get = |name: &str| {
        let mut values = params.iter().filter(|(k, _)| k == name).map(|(_, v)| v);
        values.next().map(String::as_str)
    };
    // Whoever does not know the state did not come from the sign-in that is under way.
    if get("state") != Some(state) {
        return Answer::Other(
            "400 Bad Request",
            "This is not the sign-in APICraft is waiting for.",
        );
    }
    match (get("error"), get("code")) {
        (Some(error), _) => Answer::Refused(
            error.to_string(),
            get("error_description").map(str::to_string),
        ),
        (None, Some(code)) if !code.is_empty() => Answer::Code(code.to_string()),
        _ => Answer::Nothing,
    }
}
