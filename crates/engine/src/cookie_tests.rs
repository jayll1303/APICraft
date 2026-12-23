//! Cookies end to end: sessions, the collection runner and agent mode against a local server.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

use serde_json::{Value, json};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A local server that answers by path and records each request's path and cookies. Tests reach it as two hosts: `127.0.0.1` and `localhost`.
struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    /// The header lines of each request, in lowercase.
    heads: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `answer` gives the status, extra header lines and body for a path and its `Cookie` header.
    fn start(
        answer: impl Fn(&str, &str) -> (u16, String, String) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let v4 = TcpListener::bind("127.0.0.1:0")?;
        let port = v4.local_addr()?.port();
        // `localhost` may mean ::1 first, and waiting for that to be refused is slow on Windows.
        let v6 = TcpListener::bind(("::1", port)).ok();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(answer);
        for listener in std::iter::once(v4).chain(v6) {
            let (log, answer) = (Arc::clone(&seen), Arc::clone(&answer));
            let heads = Arc::clone(&heads);
            std::thread::spawn(move || {
                for socket in listener.incoming().flatten() {
                    Self::serve(socket, &log, &heads, answer.as_ref());
                }
            });
        }
        Ok(Self { port, seen, heads })
    }

    fn serve(
        socket: TcpStream,
        log: &Mutex<Vec<String>>,
        heads: &Mutex<Vec<String>>,
        answer: &impl Fn(&str, &str) -> (u16, String, String),
    ) {
        let mut reader = BufReader::new(socket);
        let mut first = String::new();
        let _ = reader.read_line(&mut first);
        let mut cookie = String::new();
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            head.push_str(&line.to_ascii_lowercase());
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("cookie")
            {
                cookie.push_str(v.trim());
            }
        }
        let path = first.split(' ').nth(1).unwrap_or_default().to_string();
        if path.is_empty() {
            return;
        }
        if let Ok(mut heads) = heads.lock() {
            heads.push(head);
        }
        if let Ok(mut log) = log.lock() {
            log.push(format!("{path} [{cookie}]"));
        }
        let (status, headers, body) = answer(&path, &cookie);
        let content_type = if headers.contains("Content-Type:") {
            ""
        } else {
            "Content-Type: application/json\r\n"
        };
        let _ = write!(
            reader.into_inner(),
            "HTTP/1.1 {status} X\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        );
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().map(|h| h.clone()).unwrap_or_default()
    }

    /// The requests since the last call, as `path [cookies]`.
    fn take(&self) -> Vec<String> {
        self.seen
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    }
}

fn set(cookies: &[&str]) -> String {
    cookies
        .iter()
        .map(|c| format!("Set-Cookie: {c}\r\n"))
        .collect()
}

fn ok(headers: String) -> (u16, String, String) {
    (200, headers, String::from("{}"))
}

struct Fixture {
    dir: PathBuf,
    session: EngineSession,
}

impl Fixture {
    /// A collection with one GET request per `(name, url)`, in that order, two environments
    /// (`one` active, `two`) and its cookies in a file outside the collection.
    fn new(tag: &str, requests: &[(&str, String)]) -> Result<Self, Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("apicraft_cookies_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(root.join("environments"))?;
        std::fs::write(root.join("bruno.json"), r#"{"name": "Cookies"}"#)?;
        std::fs::write(root.join("environments/one.bru"), "vars {\n  a: 1\n}\n")?;
        std::fs::write(root.join("environments/two.bru"), "vars {\n  a: 2\n}\n")?;
        for (seq, (name, url)) in requests.iter().enumerate() {
            std::fs::write(
                root.join(format!("{name}.bru")),
                format!(
                    "meta {{\n  name: {name}\n  type: http\n  seq: {}\n}}\n\nget {{\n  url: {url}\n  body: none\n  auth: none\n}}\n",
                    seq + 1
                ),
            )?;
        }
        let session = Self::open(&dir)?;
        Ok(Self { dir, session })
    }

    fn open(dir: &Path) -> Result<EngineSession, EngineError> {
        let mut session = EngineSession::default();
        session.set_agent_dir(dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection {
            path: dir.join("collection"),
        })?;
        session.set_cookie_store(CookieStore::at(dir.join("config/cookies.json")));
        Ok(session)
    }

    fn append(&self, name: &str, text: &str) -> std::io::Result<()> {
        let path = self.dir.join("collection").join(format!("{name}.bru"));
        let old = std::fs::read_to_string(&path)?;
        std::fs::write(path, old + text)
    }

    fn call(&mut self, id: &str, args: Value) -> Result<Value, EngineError> {
        self.session.dispatch_json(id, &args)
    }

    fn run(&mut self, name: &str) -> Result<Value, EngineError> {
        self.call("request.run", json!({"path": format!("{name}.bru")}))
    }

    /// Whether any file below `sub` contains `text`.
    fn on_disk(&self, sub: &str, text: &str) -> std::io::Result<bool> {
        let mut dirs = vec![self.dir.join(sub)];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if String::from_utf8_lossy(&std::fs::read(&path)?).contains(text) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn the_runner_keeps_a_session_and_the_next_process_continues_it() -> TestResult {
    let server = Server::start(|path, cookie| match path {
        "/login" => ok(set(&["sid=session-0001; HttpOnly; Path=/"])),
        _ if cookie == "sid=session-0001" => ok(String::new()),
        _ => (401, String::new(), String::new()),
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "runner",
        &[
            ("login", format!("{base}/login")),
            ("me", format!("{base}/me")),
        ],
    )?;
    f.append("me", "\nassert {\n  res.status: eq 200\n}\n")?;
    f.call("collection.reload", json!({}))?;
    let run = f.call("collection.run", json!({}))?;
    assert_eq!(run["failed"], 0, "{run}");
    assert_eq!(server.take(), ["/login []", "/me [sid=session-0001]"]);

    f.session = Fixture::open(&f.dir)?;
    assert_eq!(f.run("me")?["response"]["status"], 200);
    assert!(f.on_disk("config", "session-0001")?);
    assert!(!f.on_disk("collection", "session-0001")?);
    Ok(())
}

#[test]
fn cookies_follow_path_expiry_secure_and_domain_rules() -> TestResult {
    let server = Server::start(|path, _| match path {
        "/set/all" => ok(set(&[
            "plain=1; Path=/",
            "scoped=2; Path=/api",
            "default=3",
            "gone=4; Path=/; Max-Age=0",
            "old=5; Path=/; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
            "later=6; Path=/; Max-Age=3600; HttpOnly",
            "locked=7; Path=/; Secure",
            "foreign=8; Path=/; Domain=example.com",
            "suffix=9; Path=/; Domain=com",
        ])),
        "/set/brief" => ok(set(&["brief=1; Path=/; Max-Age=3"])),
        _ => ok(String::new()),
    })?;
    let base = format!("http://localhost:{}", server.port);
    let mut f = Fixture::new(
        "rules",
        &[
            ("all", format!("{base}/set/all")),
            ("api", format!("{base}/api/x")),
            ("apiary", format!("{base}/apiary")),
            ("under", format!("{base}/set/other")),
            ("brief", format!("{base}/set/brief")),
            (
                "other-host",
                format!("http://127.0.0.1:{}/api", server.port),
            ),
        ],
    )?;
    for name in ["all", "api", "apiary", "under", "other-host"] {
        f.run(name)?;
    }
    assert_eq!(
        server.take(),
        [
            "/set/all []",
            "/api/x [scoped=2; plain=1; later=6]",
            "/apiary [plain=1; later=6]",
            "/set/other [default=3; plain=1; later=6]",
            "/api []",
        ]
    );
    let list = f.call("cookies.list", json!({}))?;
    let later = list["cookies"]
        .as_array()
        .and_then(|c| c.iter().find(|c| c["name"] == "later"))
        .ok_or("later")?;
    assert_eq!(later["http_only"], true);
    assert_eq!(later["value"], MASK);

    f.call("cookies.clear", json!({}))?;
    f.run("brief")?;
    f.run("api")?;
    std::thread::sleep(std::time::Duration::from_millis(3100));
    f.run("api")?;
    assert_eq!(
        server.take(),
        ["/set/brief []", "/api/x [brief=1]", "/api/x []"]
    );
    Ok(())
}

#[test]
fn redirects_store_and_send_cookies_per_host() -> TestResult {
    let port = Arc::new(Mutex::new(0u16));
    let known = Arc::clone(&port);
    let server = Server::start(move |path, _| {
        let port = known.lock().map(|p| *p).unwrap_or_default();
        match path {
            "/login" => (
                302,
                set(&["sid=first-host; Path=/"]) + "Location: home\r\n",
                String::new(),
            ),
            "/away" => (
                302,
                format!("Location: http://127.0.0.1:{port}/landing\r\n"),
                String::new(),
            ),
            "/landing" => ok(set(&["other=second-host; Path=/"])),
            _ => ok(String::new()),
        }
    })?;
    *port.lock().map_err(|_| "port")? = server.port;
    let base = format!("http://localhost:{}", server.port);
    let mut f = Fixture::new(
        "redirect",
        &[
            ("login", format!("{base}/login")),
            ("away", format!("{base}/away")),
        ],
    )?;
    let login = f.run("login")?;
    assert_eq!(login["response"]["final_url"], format!("{base}/home"));
    f.run("away")?;
    f.run("away")?;
    assert_eq!(
        server.take(),
        [
            "/login []",
            "/home [sid=first-host]",
            "/away [sid=first-host]",
            "/landing []",
            "/away [sid=first-host]",
            "/landing [other=second-host]",
        ]
    );
    Ok(())
}

#[test]
fn cookies_can_be_cleared_turned_off_and_differ_by_environment() -> TestResult {
    let server = Server::start(|path, _| match path {
        "/set" => ok(set(&["a=1; Path=/", "b=2; Path=/"])),
        _ => ok(String::new()),
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "control",
        &[
            ("set", format!("{base}/set")),
            ("get", format!("{base}/get")),
        ],
    )?;
    f.run("set")?;
    f.call("env.select", json!({"name": "two"}))?;
    f.run("get")?;
    f.call("env.select", json!({"name": "one"}))?;
    f.run("get")?;
    assert_eq!(f.call("cookies.clear", json!({"name": "a"}))?["removed"], 1);
    f.run("get")?;

    // Off: nothing is sent or stored, and what was stored is still there afterwards.
    f.call("cookies.enable", json!({"enabled": false}))?;
    f.run("get")?;
    f.run("set")?;
    assert_eq!(f.call("cookies.list", json!({}))?["enabled"], false);
    f.call("cookies.enable", json!({"enabled": true}))?;
    f.run("get")?;
    f.call("cookies.clear", json!({"domain": "127.0.0.1"}))?;
    f.run("get")?;
    assert_eq!(
        server.take(),
        [
            "/set []",
            "/get []",
            "/get [a=1; b=2]",
            "/get [b=2]",
            "/get []",
            "/set []",
            "/get [b=2]",
            "/get []",
        ]
    );
    Ok(())
}

#[test]
fn a_written_cookie_header_replaces_the_jar_for_that_request() -> TestResult {
    let server = Server::start(|path, _| match path {
        "/set" => ok(set(&["sid=from-jar; Path=/"])),
        "/hop" => (
            302,
            set(&["new=stored; Path=/"]) + "Location: /end\r\n",
            String::new(),
        ),
        _ => ok(String::new()),
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "written",
        &[
            ("set", format!("{base}/set")),
            ("own", format!("{base}/hop")),
            ("jar", format!("{base}/jar")),
        ],
    )?;
    f.append("own", "\nheaders {\n  cookie: mine=written\n}\n")?;
    f.call("collection.reload", json!({}))?;
    f.run("set")?;
    let own = f.run("own")?;
    assert_eq!(own["sent"]["headers"], json!([["cookie", "mine=written"]]));
    let jar = f.run("jar")?;
    assert_eq!(
        jar["sent"]["headers"],
        json!([["Cookie", format!("sid={MASK}; new={MASK}")]])
    );
    assert!(!jar["curl"].to_string().contains("from-jar"));
    assert_eq!(
        server.take(),
        [
            "/set []",
            "/hop [mine=written]",
            "/end [sid=from-jar; new=stored]",
            "/jar [sid=from-jar; new=stored]",
        ]
    );
    Ok(())
}

#[test]
fn agents_never_see_cookie_values() -> TestResult {
    let server = Server::start(|path, cookie| match path {
        "/login" => (
            200,
            set(&[
                "sid=s%3Atop-secret-0123456789; Path=/",
                "pin=42; Path=/",
                "bad=refused-secret-0123456789; Domain=com",
            ]),
            String::from(r#"{"decoded":"s:top-secret-0123456789"}"#),
        ),
        "/hop" => (
            302,
            set(&["mid=hop-secret-0123456789; Path=/"]) + "Location: /echo\r\n",
            String::new(),
        ),
        _ => (
            200,
            String::new(),
            json!({"got": cookie.replace("; ", ".")}).to_string(),
        ),
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "agent",
        &[
            ("login", format!("{base}/login")),
            ("hop", format!("{base}/hop")),
            ("leak", format!("{base}/leak?x={{{{grabbed}}}}")),
        ],
    )?;
    f.append(
        "hop",
        "\nvars:post-response {\n  grabbed: res.body.got\n}\n",
    )?;
    f.append(
        "leak",
        "\nscript:pre-request {\n  print(vars.get(\"grabbed\"));\n}\n",
    )?;
    f.call("collection.reload", json!({}))?;
    std::fs::write(
        f.dir.join("collection").join(POLICY_FILE),
        r#"{"default": {"approve_methods": ["GET"]}}"#,
    )?;
    let secrets = [
        "top-secret-0123456789",
        "hop-secret-0123456789",
        "refused-secret-0123456789",
    ];
    f.session.enable_agent_mode();
    f.session
        .set_approval_timeout(std::time::Duration::from_secs(20));

    // A person approves everything, reading the approvals from disk as the app does.
    let agent_dir = AgentDir::new(f.dir.join("agent"));
    let person = std::thread::spawn(move || {
        let mut urls = Vec::new();
        for _ in 0..1000 {
            for a in agent_dir.pending().unwrap_or_default() {
                if agent_dir.decide(&a.id, true, None).is_ok() {
                    urls.push(a.url);
                }
            }
            if urls.len() == 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        urls
    });
    let mut output = String::new();
    for name in ["login", "hop", "leak"] {
        let out = f.run(name)?;
        assert_eq!(out["response"]["status"], 200, "{out}");
        output.push_str(&out.to_string());
    }
    // The server got the real values, so they were there to leak.
    let seen = server.take().join("\n");
    assert!(
        seen.contains("/echo [sid=s%3Atop-secret-0123456789; pin=42; mid=hop-secret-0123456789]")
    );
    let urls = person.join().map_err(|_| "person")?;
    assert_eq!(urls.len(), 3);
    output.push_str(&urls.join("\n"));

    // Set-Cookie headers are masked whatever the value's length.
    assert!(
        output.contains("pin=[secret:cookie:pin]; Path=/"),
        "{output}"
    );
    assert!(output.contains("[secret:cookie:sid]"));

    f.call("cookies.list", json!({}))
        .map(|v| output.push_str(&v.to_string()))?;
    f.call("cookies.clear", json!({}))?;
    // Still hidden once the jar has forgotten them.
    for id in ["vars.list", "history.list", "agent.activity"] {
        output.push_str(&f.call(id, json!({}))?.to_string());
    }
    for secret in secrets {
        assert!(!output.contains(secret), "{secret} in {output}");
        assert!(!f.on_disk("agent", secret)?, "{secret} in the agent folder");
        assert!(!f.on_disk("collection", secret)?);
        assert!(
            f.session.history().iter().all(|h| !h.url.contains(secret)),
            "{secret} in the history"
        );
    }

    assert!(f.call("cookies.list", json!({"reveal": true})).is_err());
    assert!(f.call("cookies.enable", json!({"enabled": false})).is_err());
    Ok(())
}

#[test]
fn an_agent_cannot_be_redirected_past_the_policy() -> TestResult {
    let port = Arc::new(Mutex::new(0u16));
    let known = Arc::clone(&port);
    let server = Server::start(move |path, _| {
        let port = known.lock().map(|p| *p).unwrap_or_default();
        match path {
            "/away" => (
                302,
                format!("Location: http://127.0.0.1:{port}/private\r\n"),
                String::new(),
            ),
            "/near" => (302, String::from("Location: /home\r\n"), String::new()),
            _ => ok(String::new()),
        }
    })?;
    *port.lock().map_err(|_| "port")? = server.port;
    let base = format!("http://localhost:{}", server.port);
    let mut f = Fixture::new(
        "policy",
        &[
            ("away", format!("{base}/away")),
            ("near", format!("{base}/near")),
        ],
    )?;
    let policy = f.dir.join("collection").join(POLICY_FILE);
    f.session.enable_agent_mode();
    f.session
        .set_approval_timeout(std::time::Duration::from_millis(300));

    std::fs::write(&policy, r#"{"default": {"allow_hosts": ["localhost"]}}"#)?;
    let away = f.run("away")?;
    let error = away["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("blocked by agent policy") && error.contains("127.0.0.1"),
        "{away}"
    );
    assert_eq!(f.run("near")?["response"]["status"], 200);
    assert_eq!(server.take(), ["/away []", "/near []", "/home []"]);

    // Redirects count towards the rate limit.
    std::fs::write(&policy, r#"{"default": {"max_requests_per_minute": 1}}"#)?;
    let near = f.run("near")?;
    assert!(near["error"].to_string().contains("rate limit"), "{near}");
    assert_eq!(server.take(), ["/near []"]);

    // A person's approval covers the server they saw, not the one it points to.
    std::fs::write(&policy, r#"{"default": {"require_approval": true}}"#)?;
    let agent_dir = AgentDir::new(f.dir.join("agent"));
    let person = std::thread::spawn(move || {
        for _ in 0..200 {
            if let Some(a) = agent_dir.pending().unwrap_or_default().first() {
                return agent_dir.decide(&a.id, true, None).is_ok();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    });
    let away = f.run("away")?;
    assert!(person.join().map_err(|_| "person")?);
    assert!(
        away["error"].to_string().contains("no one approved"),
        "{away}"
    );
    assert_eq!(server.take(), ["/away []"]);
    Ok(())
}

#[test]
fn snapshots_leave_cookie_values_out() -> TestResult {
    let server = Server::start(|path, _| match path {
        "/login" => (
            200,
            set(&[
                "sid=snapshot-secret-01; Path=/",
                "uid=9876543210123456; Path=/",
            ]),
            String::new(),
        ),
        _ => (
            200,
            String::new(),
            String::from(
                r#"{"sessions":{"snapshot-secret-01":{"uid":9876543210123456}},"ok":true}"#,
            ),
        ),
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "snapshot",
        &[
            ("login", format!("{base}/login")),
            ("me", format!("{base}/me")),
        ],
    )?;
    f.run("login")?;
    f.call("request.snapshot", json!({"path": "me.bru"}))?;
    assert!(f.on_disk("collection", "[secret:cookie:sid]")?);
    assert!(!f.on_disk("collection", "snapshot-secret-01")?);
    assert!(!f.on_disk("collection", "9876543210123456")?);
    let diff = f.call("request.diff", json!({"path": "me.bru"}))?;
    assert_eq!(diff["matches"], true, "{diff}");
    Ok(())
}

/// A script that logs everything it can read one character at a time, so that masking whole
/// values afterwards cannot hide a leak.
const SLICER: &str = r#"
  let pieces = |text| {
    let out = "";
    for c in text.to_string() { out += c; out += "."; }
    out
  };
  print(pieces.call(res.headers));
  print(pieces.call(res.header("set-cookie")));
  print(pieces.call(res.text));
  print(pieces.call(res.body));
  print(pieces.call(vars.get("token")));
  print(pieces.call(vars.get("raw")));
"#;

fn spaced(text: &str) -> String {
    text.chars().flat_map(|c| [c, '.']).collect()
}

#[test]
fn agent_scripts_and_assertions_cannot_read_cookie_values() -> TestResult {
    let server = Server::start(|_, _| {
        (
            200,
            set(&["sid=tiptoptap-0123456789; Path=/"]),
            String::from(r#"{"token":"tiptoptap-0123456789","id":7}"#),
        )
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "slices",
        &[
            ("login", format!("{base}/login")),
            ("use", format!("{base}/use?t={{{{token}}}}")),
        ],
    )?;
    f.append(
        "login",
        &format!(
            "\nvars:post-response {{\n  token: res.body.token\n  raw: res.headers.set-cookie\n}}\n\nassert {{\n  res.headers.set-cookie: startsWith sid=tip\n  res.body.token: startsWith tip\n  res.body.id: eq 7\n}}\n\nscript:post-response {{{SLICER}}}\n\ntests {{{SLICER}}}\n"
        ),
    )?;
    f.append(
        "use",
        "\nscript:pre-request {\n  let t = vars.get(\"token\");\n  print(t.sub_string(0, 4) + \"-\" + t.sub_string(4));\n}\n",
    )?;
    f.call("collection.reload", json!({}))?;

    // A person's scripts and checks read the real values.
    let person = f.run("login")?;
    assert!(
        person.to_string().contains(&spaced("tiptoptap-0123456789")),
        "{person}"
    );
    assert!(
        person["assertions"]
            .as_array()
            .is_some_and(|a| a.iter().all(|a| a["passed"] == true)),
        "{person}"
    );

    f.session = Fixture::open(&f.dir)?;
    f.session.enable_agent_mode();
    let agent = f.run("login")?;
    let text = agent.to_string();
    assert_eq!(agent["script_errors"], json!([]), "{text}");
    assert!(!text.contains(&spaced("tipt")), "{text}");
    assert!(!text.contains(&spaced("ptap-")), "{text}");
    // Assertions must not answer guesses either; the rest of the body is still checked.
    let passed: Vec<bool> = agent["assertions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| a["passed"] == true)
        .collect();
    assert_eq!(passed, [false, false, true], "{text}");

    // The variable still works in a request, but a script cannot take it apart.
    server.take();
    let used = f.run("use")?;
    assert_eq!(
        server.take(),
        ["/use?t=tiptoptap-0123456789 [sid=tiptoptap-0123456789]"]
    );
    assert!(!used.to_string().contains("tipt-optap-"), "{used}");
    assert!(!used.to_string().contains("tiptoptap-0123456789"), "{used}");
    Ok(())
}

#[test]
fn echoed_and_encoded_values_are_hidden() -> TestResult {
    const BODY: &str = r#"{"plain":"to/ken+12345678==","enc":"x%3Dto%2Fken%2B12345678%3D%3D","lower":"to%2fken%2b12345678%3d%3d","twice":"to%252Fken%252B12345678%253D%253D","slashes":"to\/ken+12345678==","unicode":"to\u002fken\u002B12345678\u003d\u003d","nested":"{\"t\":\"to/ken+12345678==\"}","count":42}"#;
    let server = Server::start(|path, _| {
        if path == "/login" {
            ok(set(&["sid=to/ken+12345678==; Path=/"]))
        } else {
            (200, String::new(), String::from(BODY))
        }
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "echo",
        &[
            ("login", format!("{base}/login")),
            ("echo", format!("{base}/echo")),
        ],
    )?;
    let check = |text: &str| -> TestResult {
        assert!(!text.contains("12345678"), "{text}");
        let body: Value = serde_json::from_str(text)?;
        assert_eq!(body["plain"], "[secret:cookie:sid]");
        assert_eq!(body["count"], 42);
        let nested: Value = serde_json::from_str(body["nested"].as_str().unwrap_or_default())?;
        assert_eq!(nested["t"], "[secret:cookie:sid]");
        Ok(())
    };
    f.run("login")?;
    f.call("request.snapshot", json!({"path": "echo.bru"}))?;
    let file = f
        .dir
        .join("collection")
        .join(SNAPSHOT_DIR)
        .join("echo.json");
    let snapshot: Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    check(&snapshot["body"].to_string())?;

    f.session.enable_agent_mode();
    f.run("login")?;
    let echo = f.run("echo")?;
    check(echo["response"]["body"].as_str().unwrap_or_default())
}

#[test]
fn values_that_look_like_json_are_hidden() -> TestResult {
    let server = Server::start(|path, _| {
        if path == "/login" {
            ok(set(&[
                "list=[123456789012345]; Path=/",
                "uid=4929123456789012; Path=/",
                "pin=4711; Path=/",
            ]))
        } else {
            (
                200,
                String::from("Cookie: pin=4711\r\n"),
                String::from(
                    r#"{"text":"[123456789012345]","long":949291234567890127,"longer":14929123456789012000000,"on":true,"none":null,"n":5}"#,
                ),
            )
        }
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "json_like",
        &[
            ("login", format!("{base}/login")),
            ("echo", format!("{base}/echo")),
        ],
    )?;
    let want = json!({
        "text": "[secret:cookie:list]",
        "long": "9[secret:cookie:uid]7",
        "longer": "1[secret:cookie:uid]000000",
        "on": true, "none": null, "n": 5,
    });
    f.run("login")?;
    f.call("request.snapshot", json!({"path": "echo.bru"}))?;
    let file = f
        .dir
        .join("collection")
        .join(SNAPSHOT_DIR)
        .join("echo.json");
    let snapshot: Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    assert_eq!(snapshot["body"], want);
    let diff = f.call("request.diff", json!({"path": "echo.bru"}))?;
    assert_eq!(diff["matches"], true, "{diff}");

    f.session.enable_agent_mode();
    let echo = f.run("echo")?;
    let body = echo["response"]["body"].as_str().unwrap_or_default();
    assert_eq!(serde_json::from_str::<Value>(body)?, want);
    let headers = echo["response"]["headers"].to_string();
    assert!(headers.contains("pin=[secret:cookie:pin]"), "{headers}");
    assert!(!headers.contains("4711"), "{headers}");
    let diff = f.call("request.diff", json!({"path": "echo.bru"}))?;
    assert_eq!(diff["matches"], true, "{diff}");
    Ok(())
}

#[test]
fn everyday_cookies_do_not_change_what_an_agent_reads() -> TestResult {
    const BODY: &str = r#"{"consent":true,"enabled":true,"theme":"dark","mode":"dark","id":5,"count":5,"text":"consent=true; id=5"}"#;
    let server = Server::start(|path, _| {
        let cookies = set(&["consent=true; Path=/", "theme=dark; Path=/", "id=5; Path=/"]);
        match path {
            "/json" => (200, cookies, String::from(BODY)),
            _ => (200, cookies, String::from("true")),
        }
    })?;
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut f = Fixture::new(
        "everyday",
        &[
            ("json", format!("{base}/json")),
            ("bare", format!("{base}/bare")),
        ],
    )?;
    f.append(
        "json",
        "\nheaders {\n  Cookie: pin=4711\n}\n\nassert {\n  res.body.consent: eq true\n  res.body.enabled: isBoolean\n  res.body.theme: eq dark\n  res.body.mode: eq dark\n  res.body.id: eq 5\n  res.body.count: isNumber\n  res.body.text: contains id=5\n}\n",
    )?;
    f.append("bare", "\nassert {\n  res.body: eq true\n}\n")?;
    f.call("collection.reload", json!({}))?;
    let person = [f.run("json")?, f.run("bare")?];
    f.session.enable_agent_mode();
    let agent = [f.run("json")?, f.run("bare")?];
    for (person, agent) in person.iter().zip(&agent) {
        assert_eq!(person["assertions"], agent["assertions"]);
        assert_eq!(person["response"]["body"], agent["response"]["body"]);
        assert!(
            agent["assertions"]
                .as_array()
                .is_some_and(|a| !a.is_empty() && a.iter().all(|a| a["passed"] == true)),
            "{agent}"
        );
    }
    // The cookie headers themselves never show a value.
    let headers = agent[0]["response"]["headers"].to_string();
    for name in ["consent", "theme", "id"] {
        assert!(
            headers.contains(&format!("{name}=[secret:cookie:{name}]; Path=/")),
            "{headers}"
        );
    }
    let sent = json!([agent[0]["sent"], agent[0]["curl"], agent[1]["sent"]]).to_string();
    assert!(!sent.contains("4711") && !sent.contains("dark"), "{sent}");
    assert!(sent.contains(&format!("consent={MASK}")), "{sent}");
    Ok(())
}

#[test]
fn snapshots_hide_cookies_in_the_content_type() -> TestResult {
    let server = Server::start(|_, _| {
        (
            200,
            set(&["sid=type-secret-0123456789; Path=/"])
                + "Content-Type: application/json; session=type-secret-0123456789\r\n",
            String::from("{}"),
        )
    })?;
    let mut f = Fixture::new(
        "content_type",
        &[("a", format!("http://127.0.0.1:{}/a", server.port))],
    )?;
    f.call("request.snapshot", json!({"path": "a.bru"}))?;
    assert!(!f.on_disk("collection", "type-secret-0123456789")?);
    assert!(f.on_disk("collection", "session=[secret:cookie:sid]")?);
    Ok(())
}

#[test]
fn suggested_assertions_never_name_a_session() -> TestResult {
    let server = Server::start(|_, _| {
        (
            200,
            set(&["sid=abcdef1234567890; Path=/"]),
            String::from(r#"{"sess_abcdef1234567890":true,"plain":1}"#),
        )
    })?;
    let mut f = Fixture::new(
        "suggest",
        &[("a", format!("http://127.0.0.1:{}/a", server.port))],
    )?;
    let out = f.call(
        "request.suggest_assertions",
        json!({"path": "a.bru", "save": true}),
    )?;
    assert!(out.to_string().contains("res.body.plain"), "{out}");
    assert!(!f.on_disk("collection", "abcdef1234567890")?);
    Ok(())
}

#[test]
fn only_harmless_headers_follow_a_redirect_to_another_origin() -> TestResult {
    let port = Arc::new(Mutex::new(0u16));
    let known = Arc::clone(&port);
    let server = Server::start(move |path, _| {
        let port = known.lock().map(|p| *p).unwrap_or_default();
        let to = |url: String| (302, format!("Location: {url}\r\n"), String::new());
        match path.split('?').next().unwrap_or_default() {
            "/login" => (
                200,
                set(&["sid=session-0123456789; Path=/"]),
                String::from(r#"{"sid":"session-0123456789"}"#),
            ),
            "/away" => to(format!("http://127.0.0.1:{port}/end")),
            "/chosen" => to(format!("http://127.0.0.1:{port}/end?ticket=from-server")),
            "/near" => to(String::from("/end")),
            "/there" => to(format!("http://127.0.0.1:{port}/back")),
            "/back" => to(format!("http://localhost:{port}/end")),
            _ => ok(String::new()),
        }
    })?;
    *port.lock().map_err(|_| "port")? = server.port;
    let base = format!("http://localhost:{}", server.port);
    let names = ["away", "chosen", "near", "there"];
    let mut requests = vec![("login", format!("{base}/login"))];
    requests.extend(names.map(|n| (n, format!("{base}/{n}?s={{{{session}}}}&t={{{{copied}}}}"))));
    let mut f = Fixture::new("harmless", &requests)?;
    f.append(
        "login",
        "\nvars:post-response {\n  session: res.body.sid\n  copied: {{process.env.TOKEN}}\n}\n",
    )?;
    for name in names {
        f.append(
            name,
            "\nheaders {\n  Accept: text/x-test\n  X-Session: {{session}}\n  X-Copied: {{copied}}\n  X-Api-Key: literal-key\n  X-Plain: hello\n}\n",
        )?;
    }
    f.call("collection.reload", json!({}))?;
    f.session
        .collection
        .as_mut()
        .ok_or("collection")?
        .dotenv
        .insert(String::from("TOKEN"), String::from("dotenv-token"));

    for agent in [false, true] {
        if agent {
            f.session.enable_agent_mode();
        }
        f.run("login")?;
        for name in names {
            server.take();
            let before = server.heads().len();
            f.run(name)?;
            let paths = server.take();
            let heads = server.heads().split_off(before);
            let own = |head: &str| {
                [
                    "session: session-",
                    "copied: dotenv-",
                    "key: literal-",
                    "plain: hello",
                ]
                .iter()
                .filter(|h| head.contains(**h))
                .count()
            };
            assert_eq!(own(&heads[0]), 4, "{name}");
            assert!(paths[0].contains("s=session-0123456789&t=dotenv-token"));
            assert!(heads.iter().all(|h| h.contains("accept: text/x-test")));
            let kept = if name == "near" { 4 } else { 0 };
            assert!(heads[1..].iter().all(|h| own(h) == kept), "{name}");
            // The new address is what the server said, and cookies are those of its host.
            let expected: &[&str] = match name {
                "near" => &["/end [sid=session-0123456789]"],
                "chosen" => &["/end?ticket=from-server []"],
                "there" => &["/back []", "/end [sid=session-0123456789]"],
                _ => &["/end []"],
            };
            assert_eq!(paths[1..], *expected, "{name}");
        }
    }
    Ok(())
}

#[test]
fn the_rate_limit_counts_from_when_a_request_is_sent() -> TestResult {
    let server = Server::start(|path, _| match path {
        "/a" => (302, String::from("Location: /b\r\n"), String::new()),
        _ => ok(String::new()),
    })?;
    let mut f = Fixture::new(
        "charge",
        &[("a", format!("http://127.0.0.1:{}/a", server.port))],
    )?;
    std::fs::write(
        f.dir.join("collection").join(POLICY_FILE),
        r#"{"default": {"require_approval": true, "max_requests_per_minute": 5}}"#,
    )?;
    f.session.enable_agent_mode();
    f.session
        .set_approval_timeout(std::time::Duration::from_secs(20));
    let sent = Arc::clone(&f.session.agent.as_ref().ok_or("agent mode")?.sent);
    let agent_dir = AgentDir::new(f.dir.join("agent"));
    let person = std::thread::spawn(move || {
        for _ in 0..500 {
            if let Some(a) = agent_dir.pending().unwrap_or_default().first() {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let at = std::time::Instant::now();
                return agent_dir.decide(&a.id, true, None).ok().map(|_| at);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    });
    f.run("a")?;
    let approved = person.join().map_err(|_| "person")?.ok_or("approval")?;
    assert_eq!(server.take(), ["/a []", "/b []"]);
    {
        let sent = sent.lock().map_err(|_| "sent")?;
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|at| *at >= approved), "charged too early");
    }

    // Nobody approves: nothing is sent, so nothing is charged.
    f.session
        .set_approval_timeout(std::time::Duration::from_millis(250));
    f.run("a")?;
    assert_eq!(sent.lock().map_err(|_| "sent")?.len(), 2);
    Ok(())
}

#[test]
fn clearing_and_turning_off_wait_for_another_process() -> TestResult {
    let server = Server::start(|_, _| ok(set(&["a=1; Path=/"])))?;
    let mut f = Fixture::new(
        "locked",
        &[("a", format!("http://127.0.0.1:{}/a", server.port))],
    )?;
    f.run("a")?;
    let file = f.dir.join("config/cookies.json");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file.with_extension("lock"))?;
    lock.lock()?;

    // Another process is in the middle of a change: it read before and writes after.
    let store = CookieStore::at(file.clone());
    let off = std::thread::spawn(move || {
        store
            .set_enabled(false, cookies::LOCK_WAIT)
            .map_err(|e| e.to_string())
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut theirs: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
    assert_eq!(theirs["enabled"], true, "off did not wait");
    theirs["environments"]["theirs"] = theirs["environments"]["one"].clone();
    std::fs::write(&file, theirs.to_string())?;
    drop(lock);
    off.join().map_err(|_| "off")??;
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
    assert_eq!(now["enabled"], false);
    assert!(
        now["environments"]["theirs"].is_array(),
        "a change was lost"
    );
    Ok(())
}
