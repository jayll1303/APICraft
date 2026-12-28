//! Server-sent events in runs, and ways an agent could try to get more out of them than out of an
//! ordinary response.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A named secret, a cookie and a short named secret.
pub(crate) const NAMED: &str = "fixture-named-value";
pub(crate) const COOKIE: &str = "fixture-cookie-0123456789";
pub(crate) const PIN: &str = "482915";

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                    Set-Cookie: sid=fixture-cookie-0123456789; Path=/\r\n";

/// Pieces of the secrets as the server sends them.
const PIECES: [&str; 6] = [
    "fixture-na",
    "med-value",
    "fixture-cookie",
    "-0123456789",
    "482",
    "915",
];

fn halves() -> String {
    let (named, cookie) = (NAMED.split_at(10), COOKIE.split_at(14));
    format!(
        "data: {}\n\ndata: {}\n\ndata: {{\"t\":\"{}\"}}\n\ndata: {{\"t\":\"{}\"}}\n\n\
         id: 482\ndata: ok\n\nid: 915\ndata: ok\n\n",
        named.0, named.1, cookie.0, cookie.1
    )
}

fn serve(path: &str, socket: &mut TcpStream) -> std::io::Result<()> {
    if let Some(to) = path.strip_prefix("/redirect?") {
        return write!(
            socket,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    write!(socket, "{HEAD}Connection: close\r\n")?;
    match path {
        "/halves" => write!(socket, "\r\n{}", halves()),
        // The connection stays open after half a secret.
        "/half" => {
            write!(socket, "\r\ndata: 1\n\ndata: {}\n\n", &NAMED[..10])?;
            socket.flush()?;
            std::thread::sleep(Duration::from_secs(60));
            Ok(())
        }
        "/chosen" => write!(
            socket,
            "\r\ndata: fixture-chosen-secret\n\ndata: fixture-written-secret\n\n"
        ),
        "/named" => write!(socket, "\r\ndata: key {NAMED}\n\ndata: 1\n\n"),
        "/broken" => write!(socket, "Content-Length: 100\r\n\r\ndata: 1\n\n"),
        "/token" => write!(
            socket,
            "\r\ndata: {{\"access_token\":\"fixture-access\",\"token_type\":\"Bearer\"}}\n\n\
             data: fixture-access\n\n"
        ),
        "/endless" => {
            write!(socket, "\r\n")?;
            loop {
                socket.write_all("data: 0123456789\n\n".repeat(100).as_bytes())?;
            }
        }
        _ => write!(socket, "\r\ndata: 1\n\ndata: 2\n\n"),
    }
}

pub(crate) struct Setup {
    pub dir: PathBuf,
    pub port: u16,
    pub session: EngineSession,
    /// The messages that reached the server.
    pub received: Arc<Mutex<Vec<String>>>,
    /// How many requests reached the server.
    seen: Arc<AtomicUsize>,
}

impl Setup {
    pub fn new(tag: &str, policy: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let seen = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&seen);
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::Relaxed);
                let log = Arc::clone(&log);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(socket);
                    let mut first = String::new();
                    let _ = reader.read_line(&mut first);
                    let mut line = String::new();
                    let mut key = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 2 {
                        if let Some(value) = line.strip_prefix("Sec-WebSocket-Key: ") {
                            key = value.trim().to_string();
                        }
                        line.clear();
                    }
                    let path = first.split(' ').nth(1).unwrap_or_default();
                    let mut socket = reader.into_inner();
                    let _ = if key.is_empty() || path.starts_with("/redirect") {
                        serve(path, &mut socket)
                    } else {
                        socket_tests::serve(path, &key, socket, &log)
                    };
                });
            }
        });
        let dir = std::env::temp_dir().join(format!("apicraft_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(root.join(POLICY_FILE), policy)?;
        let mut session = EngineSession::with_options(TransportOptions {
            timeout: Duration::from_secs(20),
            ..TransportOptions::default()
        });
        session.set_agent_dir(dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection { path: root })?;
        session.secrets = SecretStore::at(dir.join("secrets.json"), Err(String::from("a test")));
        session.cookies = CookieStore::default();
        session.dispatch_json("env.create", &json!({"name": "local"}))?;
        session.dispatch_json("env.select", &json!({"name": "local"}))?;
        for (key, value) in [("named", NAMED), ("pin", PIN)] {
            session.dispatch_json(
                "env.set_var",
                &json!({"key": key, "value": value, "secret": true}),
            )?;
        }
        session.set_approval_timeout(Duration::from_millis(300));
        Ok(Self {
            dir,
            port,
            session,
            received,
            seen,
        })
    }

    pub fn agent(tag: &str, policy: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let mut setup = Self::new(tag, policy)?;
        setup.session.enable_agent_mode();
        setup
            .session
            .set_approval_timeout(Duration::from_millis(300));
        Ok(setup)
    }

    /// Writes a request to `path` of the server.
    fn request(&mut self, method: &str, path: &str, more: &str) -> TestResult {
        std::fs::write(
            self.dir.join("collection/r.bru"),
            format!(
                "meta {{\n  name: r\n  type: http\n  seq: 1\n}}\n\n{method} {{\n  url: \
                 http://127.0.0.1:{}{path}\n  body: none\n  auth: none\n}}\n{more}",
                self.port
            ),
        )?;
        self.session.dispatch(EngineCommand::ReloadCollection)?;
        Ok(())
    }

    pub fn run(&mut self, mut args: Value) -> Result<Value, EngineError> {
        args["path"] = "r.bru".into();
        self.session.dispatch_json("request.run", &args)
    }

    pub fn seen(&self) -> usize {
        self.seen.load(Ordering::Relaxed)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Fails when `text` has a secret, or a piece of one.
pub(crate) fn assert_clean(text: &str) {
    for secret in [NAMED, COOKIE, PIN].into_iter().chain(PIECES) {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[test]
fn a_person_sees_events_as_they_arrive() -> TestResult {
    let mut s = Setup::new("stream_live", "{}")?;
    s.request("get", "/", "assert {\n  res.status: eq 200\n}\n")?;
    let (sender, heard) = channel();
    let sender = std::sync::Mutex::new(sender);
    s.session.set_stream_sink(move |news| {
        if let Ok(sender) = sender.lock() {
            let _ = sender.send(news);
        }
    });
    let out = s.run(json!({}))?;
    assert_eq!(out["error"], Value::Null);
    assert_eq!(
        out["response"]["stream"],
        json!({"kind": "events", "count": 2, "end": "closed"})
    );
    assert_eq!(out["response"]["body"], "data: 1\n\ndata: 2\n\n");
    let news: Vec<StreamNews> = heard.try_iter().collect();
    assert!(matches!(&news[0], StreamNews::Opened { status: 200, .. }));
    assert_eq!(news.len(), 3);
    Ok(())
}

#[test]
fn an_agent_gets_no_event_before_the_whole_stream_was_searched() -> TestResult {
    let mut s = Setup::agent("stream_sink", "{}")?;
    s.request("get", "/halves", "")?;
    let heard = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&heard);
    s.session.set_stream_sink(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    s.run(json!({}))?;
    assert_eq!(heard.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn a_secret_in_two_events_reaches_no_agent_script_or_log() -> TestResult {
    let mut s = Setup::agent("stream_halves", "{}")?;
    s.request(
        "get",
        "/halves",
        "\nvars:post-response {\n  kept: res.body\n}\n\n\
         assert {\n  res.body: contains nothing\n}\n\n\
         script:post-response {\n  for part in res.body.split(\"\\n\") { print(part); }\n}\n",
    )?;
    let report = s.run(json!({}))?;
    assert_eq!(report["script_errors"], json!([]), "{report}");
    assert!(
        report["logs"].as_array().is_some_and(|l| l.len() > 4),
        "{report}"
    );
    let out = report.to_string();
    for label in ["[secret:named]", "[secret:cookie:sid]", "[secret:pin]"] {
        assert!(out.contains(label), "{out}");
    }
    assert_clean(&out);
    // What the run left behind, for the agent and in files.
    let vars = s.session.dispatch_json("vars.list", &Value::Null)?;
    assert!(vars.to_string().contains("[secret:named]"), "{vars}");
    assert_clean(&vars.to_string());
    let history = s.session.dispatch_json("history.list", &Value::Null)?;
    assert_clean(&history.to_string());
    let mut files = 0;
    for dir in ["agent", "agent/responses"] {
        for file in std::fs::read_dir(s.dir.join(dir))?.flatten() {
            if file.path().is_file() {
                files += 1;
                assert_clean(&std::fs::read_to_string(file.path())?);
            }
        }
    }
    assert!(files >= 2, "{files} files");
    Ok(())
}

#[test]
fn a_snapshot_has_no_secret_in_pieces() -> TestResult {
    let mut s = Setup::new("stream_snapshot", "{}")?;
    s.request("get", "/halves", "")?;
    s.session
        .dispatch_json("request.snapshot", &json!({"path": "r.bru"}))?;
    let file = s.dir.join("collection").join(SNAPSHOT_DIR).join("r.json");
    let text = std::fs::read_to_string(file)?;
    // The short value stays: in a file it could be anything.
    for piece in &PIECES[..4] {
        assert!(!text.contains(piece), "{piece} in {text}");
    }
    let diff = s
        .session
        .dispatch_json("request.diff", &json!({"path": "r.bru"}))?;
    assert_eq!(diff["matches"], true, "{diff}");
    Ok(())
}

#[test]
fn stopping_a_stream_inside_a_secret_shows_no_half_of_it() -> TestResult {
    let mut s = Setup::agent("stream_cut", "{}")?;
    s.request("get", "/half", "")?;
    for (limit, end) in [
        (json!({"max_events": 2}), "count_limit"),
        (json!({"max_seconds": 1}), "time_limit"),
    ] {
        let started = Instant::now();
        let out = s.run(limit)?;
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(
            out["response"]["stream"],
            json!({"kind": "events", "count": 2, "end": end})
        );
        assert_eq!(
            out["response"]["body"],
            "data: 1\n\ndata: [secret:named]\n\n"
        );
    }
    Ok(())
}

/// Stores a secret as the agent of `s`, and has another in a request file.
pub(crate) fn choose_secrets(s: &mut Setup) -> TestResult {
    std::fs::write(
        s.dir.join("collection/other.bru"),
        "meta {\n  name: other\n  type: http\n  seq: 2\n}\n\nget {\n  url: http://127.0.0.1/\n  \
         body: none\n  auth: oauth2\n}\n\nauth:oauth2 {\n  grant_type: client_credentials\n  \
         access_token_url: http://127.0.0.1/\n  client_id: a\n  \
         client_secret: fixture-written-secret\n}\n",
    )?;
    let chosen = json!({"key": "chosen", "value": "fixture-chosen-secret", "secret": true});
    s.session.dispatch_json("env.set_var", &chosen)?;
    Ok(())
}

/// Fails when a script of the last run, which logged its response in pieces, had a chosen secret,
/// or when the agent's log and stored responses have one.
pub(crate) fn assert_chosen_hidden(s: &mut Setup, out: &Value) -> TestResult {
    assert_eq!(out["script_errors"], json!([]), "{out}");
    let logs = out["logs"].to_string();
    assert!(logs.contains("[secret"), "{out}");
    let mut texts = vec![out.to_string()];
    for command in ["vars.list", "history.list", "agent.activity"] {
        texts.push(s.session.dispatch_json(command, &json!({}))?.to_string());
    }
    let mut files = 0;
    for dir in ["agent", "agent/responses"] {
        for file in std::fs::read_dir(s.dir.join(dir))?.flatten() {
            if file.path().is_file() {
                files += 1;
                texts.push(std::fs::read_to_string(file.path())?);
            }
        }
    }
    assert!(files >= 2, "{files} files");
    for text in texts {
        for piece in ["fixture", "chosen.", "written."] {
            assert!(!text.contains(piece), "{piece} in {text}");
        }
    }
    Ok(())
}

#[test]
fn a_script_gets_no_secret_an_agent_chose_from_a_stream() -> TestResult {
    let mut s = Setup::agent("stream_chosen", "{}")?;
    choose_secrets(&mut s)?;
    s.request(
        "get",
        "/chosen",
        "\nscript:post-response {\n  for part in res.body.split(\"-\") { print(part + \".\"); }\n}\n",
    )?;
    let out = s.run(json!({}))?;
    assert_chosen_hidden(&mut s, &out)
}

#[test]
fn a_stream_is_no_false_change_where_a_secret_is_not_known() -> TestResult {
    let mut s = Setup::new("stream_unknown", "{}")?;
    s.request("get", "/named", "")?;
    let path = json!({"path": "r.bru"});
    s.session.dispatch_json("request.snapshot", &path)?;
    let file = s.dir.join("collection").join(SNAPSHOT_DIR).join("r.json");
    let snapshot = std::fs::read_to_string(&file)?;
    assert!(snapshot.contains("key [secret:named]"), "{snapshot}");
    // Another computer, which has none of the secrets.
    let empty = SecretStore::at(s.dir.join("there.json"), Err(String::from("a test")));
    s.session.secrets = empty;
    let diff = s.session.dispatch_json("request.diff", &path)?;
    assert_eq!(diff["matches"], true, "{diff}");
    // What changed next to it is still found.
    std::fs::write(&file, snapshot.replace("data: 1", "data: 2"))?;
    let diff = s.session.dispatch_json("request.diff", &path)?;
    assert_eq!(diff["matches"], false, "{diff}");
    Ok(())
}

#[test]
fn a_token_in_an_event_becomes_a_secret() -> TestResult {
    let mut s = Setup::agent("stream_token", "{}")?;
    s.request("get", "/token", "")?;
    let out = s.run(json!({}))?.to_string();
    assert!(!out.contains("fixture-access"), "{out}");
    Ok(())
}

#[test]
fn the_policy_holds_for_streams() -> TestResult {
    let policy = r#"{"default": {"allow_hosts": ["127.0.0.1"], "deny_methods": ["DELETE"],
        "approve_methods": ["POST"], "max_requests_per_minute": 2}}"#;
    let mut s = Setup::agent("stream_policy", policy)?;
    let port = s.port;
    for (method, path, why) in [
        ("delete", String::from("/"), "DELETE is not allowed"),
        ("post", String::from("/"), "no one approved it"),
        (
            "get",
            format!("/redirect?http://localhost:{port}/"),
            "not in allow_hosts",
        ),
    ] {
        s.request(method, &path, "")?;
        let before = s.seen();
        let out = s.run(json!({}))?;
        let error = out["error"].as_str().unwrap_or_default();
        assert!(error.contains(why), "{out}");
        assert_eq!(out["response"], Value::Null);
        // The redirect itself was sent, what it leads to was not.
        assert_eq!(s.seen() - before, usize::from(method == "get"));
    }
    s.request("get", "/", "")?;
    assert_eq!(s.run(json!({}))?["error"], Value::Null);
    let out = s.run(json!({}))?;
    assert!(out["error"].to_string().contains("rate limit"), "{out}");
    Ok(())
}

#[test]
fn an_endless_stream_ends_and_a_broken_one_says_so() -> TestResult {
    let mut s = Setup::agent("stream_endless", "{}")?;
    s.request("get", "/endless", "")?;
    let out = s.run(json!({"max_events": 50}))?;
    assert_eq!(
        out["response"]["stream"],
        json!({"kind": "events", "count": 50, "end": "count_limit"})
    );
    let out = s.run(json!({}))?;
    assert_eq!(out["response"]["stream"]["count"], MAX_STREAM_COUNT);

    s.request("get", "/broken", "")?;
    let out = s.run(json!({}))?;
    assert_eq!(out["response"]["body"], "data: 1\n\n");
    assert!(out["error"].to_string().contains("connection broke"));
    for bad in [
        json!({"max_events": 0}),
        json!({"max_events": 10_001}),
        json!({"max_seconds": 301}),
        json!({"max_seconds": "x"}),
    ] {
        assert!(s.run(bad.clone()).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn a_run_can_be_stopped_from_another_thread() -> TestResult {
    let mut s = Setup::new("stream_cancel", "{}")?;
    s.request("get", "/half", "")?;
    let plan = s.session.plan_run(Path::new("r.bru"), None)?;
    let live = plan.live.clone();
    let transport = s.session.transport();
    let running = std::thread::spawn(move || plan.execute(transport.as_ref()));
    std::thread::sleep(Duration::from_millis(500));
    live.stop();
    let started = Instant::now();
    let result = running.join().map_err(|_| "the run")?;
    assert!(started.elapsed() < Duration::from_secs(10));
    let stream = result.report.response.and_then(|r| r.stream);
    assert_eq!(stream.map(|s| s.end), Some(StreamEnd::Cancelled));
    Ok(())
}
