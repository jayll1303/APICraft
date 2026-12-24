//! Secrets limited to some hosts, end to end: requests, redirects, scripts and agents. The local
//! server is reached as two hosts, `127.0.0.1` and `localhost`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "s3cret-value/1";

/// Answers every request with 200, or with a redirect to what follows `/to/`; `@` in it stands
/// for the secret. Records each request.
fn serve() -> std::io::Result<(u16, Arc<Mutex<Vec<String>>>)> {
    let v4 = TcpListener::bind("127.0.0.1:0")?;
    let port = v4.local_addr()?.port();
    let v6 = TcpListener::bind(("::1", port)).ok();
    let seen = Arc::new(Mutex::new(Vec::new()));
    for listener in std::iter::once(v4).chain(v6) {
        let seen = Arc::clone(&seen);
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let mut reader = BufReader::new(socket);
                let (mut request, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap_or(0);
                    }
                    request.push_str(&line);
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                request.push_str(&String::from_utf8_lossy(&body));
                let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                let head = match path.split_once("/to/") {
                    Some((_, to)) => format!(
                        "302 Found\r\nLocation: http://{}",
                        to.replace('@', "s3cret-value%2F1")
                    ),
                    None => String::from("200 OK"),
                };
                if let Ok(mut seen) = seen.lock() {
                    seen.push(request);
                }
                let _ = write!(
                    reader.into_inner(),
                    "HTTP/1.1 {head}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
            }
        });
    }
    Ok((port, seen))
}

struct Fixture {
    dir: PathBuf,
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    session: EngineSession,
}

impl Fixture {
    /// Two environments; in `one`, the active one, `token` is limited to `127.0.0.1`.
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let (port, seen) = serve()?;
        let dir = std::env::temp_dir().join(format!("apicraft_limit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(root.join("environments"))?;
        std::fs::write(root.join("bruno.json"), r#"{"name": "Limits"}"#)?;
        for env in ["one", "two"] {
            std::fs::write(
                root.join(format!("environments/{env}.bru")),
                "vars {\n  a: 1\n}\n",
            )?;
        }
        let mut session = EngineSession::default();
        session.set_agent_dir(dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection { path: root })?;
        session.set_secret_store(SecretStore::at(
            dir.join("config/secrets.json"),
            Err(String::from("a test")),
        ));
        session.set_cookie_store(CookieStore::at(dir.join("config/cookies.json")));
        let mut f = Self {
            dir,
            port,
            seen,
            session,
        };
        f.call(
            "env.set_var",
            json!({"key": "token", "value": SECRET, "secret": true}),
        )?;
        f.call(
            "secrets.limit",
            json!({"key": "token", "hosts": ["127.0.0.1"]}),
        )?;
        Ok(f)
    }

    fn call(&mut self, id: &str, args: Value) -> Result<Value, EngineError> {
        self.session.dispatch_json(id, &args)
    }

    /// Runs a request to `path` on `host`, with `rest` as further blocks.
    fn run(&mut self, host: &str, path: &str, rest: &str) -> Result<Value, EngineError> {
        let method = if rest.contains("body:") {
            "post"
        } else {
            "get"
        };
        std::fs::write(
            self.dir.join("collection/r.bru"),
            format!(
                "meta {{\n  name: R\n  type: http\n  seq: 1\n}}\n\n{method} {{\n  url: http://{host}:{}{path}\n}}\n\n{rest}",
                self.port
            ),
        )?;
        self.call("collection.reload", json!({}))?;
        self.call("request.run", json!({"path": "r.bru"}))
    }

    fn take(&self) -> Vec<String> {
        self.seen
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    }
}

impl From<std::io::Error> for EngineError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn error(run: &Value) -> &str {
    run["error"].as_str().unwrap_or_default()
}

const BEARER: &str = "auth:bearer {\n  token: {{token}}\n}\n";

#[test]
fn a_limited_secret_goes_to_its_hosts_alone() -> TestResult {
    let mut f = Fixture::new("hosts")?;
    let ways = [
        ("/", BEARER),
        (
            "/",
            "auth:basic {\n  username: u\n  password: {{token}}\n}\n",
        ),
        ("/", "headers {\n  X-Key: {{token}}\n}\n"),
        ("/", "body:json {\n  {\"a\": \"{{token}}\"}\n}\n"),
        ("/?k={{token}}", ""),
        (
            "/",
            "vars:pre-request {\n  t: x{{token}}\n}\n\nheaders {\n  X-Key: {{t}}\n}\n",
        ),
    ];
    for (path, rest) in ways {
        let run = f.run("127.0.0.1", path, rest)?;
        assert_eq!(run["response"]["status"], 200, "{rest}: {run}");
        assert_eq!(f.take().len(), 1);
        for host in ["localhost", "sub.127.0.0.1.nip.invalid"] {
            let run = f.run(host, path, rest)?;
            let why = error(&run);
            assert!(
                why.contains("'token' may only be sent to 127.0.0.1"),
                "{rest}: {run}"
            );
            assert!(
                why.contains(host) && !run.to_string().contains(SECRET),
                "{run}"
            );
        }
        assert!(f.take().is_empty(), "nothing was sent");
        // The same rule for curl exports.
        let curl = f.call("request.curl", json!({"path": "r.bru"}));
        assert!(curl.is_err_and(|e| e.to_string().contains("may only be sent")));
    }

    // Requests without it go anywhere, and so does it once a person removes the limit.
    assert_eq!(f.run("localhost", "/", "")?["response"]["status"], 200);
    f.call("secrets.limit", json!({"key": "token", "hosts": []}))?;
    assert_eq!(f.run("localhost", "/", BEARER)?["response"]["status"], 200);
    assert!(f.take()[1].contains(SECRET));
    Ok(())
}

#[test]
fn a_redirect_elsewhere_does_not_carry_it() -> TestResult {
    let mut f = Fixture::new("redirect")?;
    let port = f.port;
    // Headers stay behind; the request itself may go on.
    let rest = format!("{BEARER}\nheaders {{\n  X-Key: {{{{token}}}}\n}}\n");
    let run = f.run("127.0.0.1", &format!("/to/localhost:{port}/end"), &rest)?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    let seen = f.take();
    assert!(
        seen[0].contains(SECRET) && !seen[1].contains("s3cret"),
        "{seen:?}"
    );

    // A header that is repeated, or an address with the secret in it, stops the redirect.
    let agent = "headers {\n  User-Agent: {{token}}\n}\n";
    for (path, rest) in [
        (format!("/to/localhost:{port}/end"), agent),
        (format!("/to/localhost:{port}/end?t=@"), BEARER),
    ] {
        let run = f.run("127.0.0.1", &path, rest)?;
        assert!(
            error(&run).contains("redirect not followed: secret 'token'"),
            "{run}"
        );
        assert_eq!(f.take().len(), 1);
    }
    // On its own host it is fine.
    let run = f.run(
        "127.0.0.1",
        &format!("/to/127.0.0.1:{port}/end?t=@"),
        BEARER,
    )?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    Ok(())
}

#[test]
fn scripts_get_it_only_for_its_hosts() -> TestResult {
    let mut f = Fixture::new("scripts")?;
    let copy = "script:pre-request {\n  vars.set(\"copy\", \"\" + env.get(\"token\"));\n}\n";
    f.run("localhost", "/", copy)?;
    let copied = f.session.runtime_vars().get("copy").cloned();
    assert!(copied.is_some_and(|c| !c.contains("s3cret")));
    f.run("127.0.0.1", "/", copy)?;
    assert_eq!(
        f.session.runtime_vars().get("copy").map(String::as_str),
        Some(SECRET)
    );
    f.take();

    // The copy is limited like the secret, in another environment too, and is not lost.
    let sends = "auth:basic {\n  username: u\n  password: {{copy}}\n}\n";
    for env in ["one", "two"] {
        f.call("env.select", json!({"name": env}))?;
        let run = f.run("localhost", "/", sends)?;
        assert!(error(&run).contains("'token' may only be sent to"), "{run}");
        let run = f.run(
            "localhost",
            "/",
            "script:pre-request {\n  req.set_header(\"X\", \"\" + vars.get(\"copy\"));\n}\n",
        )?;
        assert!(!f.take().concat().contains("s3cret"), "{run}");
        assert_eq!(
            f.session.runtime_vars().get("copy").map(String::as_str),
            Some(SECRET)
        );
    }
    f.call("env.select", json!({"name": "one"}))?;
    assert_eq!(f.run("127.0.0.1", "/", sends)?["response"]["status"], 200);
    f.take();

    // A script that reads it and then sends the request elsewhere, whatever it did to the value.
    let port = f.port;
    let run = f.run(
        "127.0.0.1",
        "/",
        &format!("script:pre-request {{\n  req.set_header(\"X\", env.get(\"token\").sub_string(3));\n  req.url = \"http://localhost:{port}/\";\n}}\n"),
    )?;
    assert!(error(&run).contains("a script changed where"), "{run}");
    assert!(f.take().is_empty());
    Ok(())
}

#[test]
fn agents_are_limited_and_cannot_change_the_limit() -> TestResult {
    let mut f = Fixture::new("agent")?;
    f.session.enable_agent_mode();
    assert_eq!(f.run("127.0.0.1", "/", BEARER)?["response"]["status"], 200);
    assert!(error(&f.run("localhost", "/", BEARER)?).contains("may only be sent"));
    let draft = json!({"path": "r.bru", "request": {"url": format!("http://localhost:{}/?k={{{{token}}}}", f.port)}});
    assert!(error(&f.call("request.run", draft)?).contains("may only be sent"));

    for (id, args) in [
        ("secrets.limit", json!({"key": "token", "hosts": []})),
        (
            "secrets.limit",
            json!({"key": "token", "hosts": ["localhost"]}),
        ),
        ("env.remove_var", json!({"key": "token"})),
        ("env.set_var", json!({"key": "token", "value": "x"})),
    ] {
        let refused = f.call(id, args);
        assert!(
            refused.is_err_and(|e| e.to_string().contains("only a person")),
            "{id}"
        );
    }
    // A new value is no way around the limit either.
    f.call(
        "env.set_var",
        json!({"key": "token", "value": "agent-value", "secret": true}),
    )?;
    let status = f.call("secrets.status", json!({}))?;
    assert_eq!(status["limits"][0]["hosts"], json!(["127.0.0.1"]));
    assert!(error(&f.run("localhost", "/", BEARER)?).contains("may only be sent"));
    let shown = f.call("env.get", json!({}))?;
    assert_eq!(shown["vars"][1]["hosts"], json!(["127.0.0.1"]));
    Ok(())
}

#[test]
fn a_request_that_needs_an_unreadable_secret_is_not_sent() -> TestResult {
    let mut f = Fixture::new("unreadable")?;
    std::fs::write(
        f.dir.join("config/secrets.store.json"),
        r#"{"version":1,"keychain":{"id":"gone","parts":1}}"#,
    )?;
    let run = f.run("127.0.0.1", "/", BEARER)?;
    assert!(error(&run).contains("'token' has no value"), "{run}");
    assert!(error(&run).contains("system keychain"), "{run}");
    assert!(f.take().is_empty());
    assert_eq!(f.run("127.0.0.1", "/", "")?["response"]["status"], 200);
    assert!(
        f.call(
            "env.set_var",
            json!({"key": "x", "value": "y", "secret": true})
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn only_secrets_can_be_limited_and_only_to_hosts() -> TestResult {
    let mut f = Fixture::new("args")?;
    for args in [
        json!({"key": "a", "hosts": ["x.test"]}),
        json!({"key": "token"}),
        json!({"key": "token", "hosts": ["https://x.test/"]}),
    ] {
        assert!(f.call("secrets.limit", args).is_err());
    }
    assert_eq!(f.session.secret_status().limits[0].hosts, ["127.0.0.1"]);
    Ok(())
}

#[test]
fn the_log_tells_a_host_limit_from_the_policy() -> TestResult {
    let mut f = Fixture::new("log")?;
    std::fs::write(
        f.dir.join("collection").join(POLICY_FILE),
        r#"{"default": {"allow_hosts": ["127.0.0.1", "localhost"]}}"#,
    )?;
    f.session.enable_agent_mode();
    let port = f.port;
    let last = |f: &Fixture| {
        let entry = AgentDir::new(f.dir.join("agent")).activity(1).pop();
        entry.and_then(|mut e| e.requests.pop()).ok_or("not logged")
    };
    f.run(
        "127.0.0.1",
        &format!("/to/localhost:{port}/end?t=@"),
        BEARER,
    )?;
    let limited = last(&f)?;
    assert_eq!(limited.outcome, RequestOutcome::Failed, "{limited:?}");
    f.run("127.0.0.1", "/to/elsewhere.test/", "")?;
    let blocked = last(&f)?;
    assert_eq!(blocked.outcome, RequestOutcome::Blocked);
    let reason = blocked.reason.unwrap_or_default();
    assert!(
        reason.starts_with("redirect refused: host 'elsewhere.test'"),
        "{reason}"
    );
    // Refused before it was put together, it is still listed with its address.
    f.run("localhost", "/x", BEARER)?;
    let unsent = last(&f)?;
    assert_eq!(unsent.outcome, RequestOutcome::Failed);
    assert!(unsent.url.contains("localhost") && unsent.method == "GET");
    Ok(())
}
