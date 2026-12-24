//! The activity log of agents: what it says about allowed, approved and blocked requests, and
//! what it leaves out.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server that numbers its answers. Each has a login's worth of secrets.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let count = AtomicUsize::new(1);
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let n = count.fetch_add(1, Ordering::Relaxed);
            let body = json!({
                "total": n,
                "status": "open",
                "access_token": format!("fixture-access-{n}"),
                "ref": format!("fixture0reference0{n}"),
                "echo": "fixture-named",
                "cookie": "fixture-sid",
            })
            .to_string();
            let mut socket = reader.into_inner();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nSet-Cookie: sid=fixture-sid; Path=/\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            // Closing with a body unread would break the connection before the answer is read.
            let _ = socket.shutdown(Shutdown::Write);
            let _ = socket.read_to_end(&mut Vec::new());
        }
    });
    Ok(port)
}

struct Setup {
    dir: PathBuf,
    session: EngineSession,
}

impl Setup {
    fn new(tag: &str, policy: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let port = serve()?;
        let dir = std::env::temp_dir().join(format!("apicraft_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(root.join(POLICY_FILE), policy)?;
        for method in ["get", "post", "delete"] {
            std::fs::write(
                root.join(format!("{method}.bru")),
                format!(
                    "meta {{\n  name: {method}\n  type: http\n  seq: 1\n}}\n\n{method} {{\n  url: http://127.0.0.1:{port}/x?key={{{{named}}}}\n  body: none\n  auth: none\n}}\n"
                ),
            )?;
        }
        let mut session = EngineSession::default();
        session.set_agent_dir(dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection { path: root.clone() })?;
        session.secrets = SecretStore::at(dir.join("secrets.json"), Err(String::from("a test")));
        session.cookies = CookieStore::default();
        session.dispatch_json("env.create", &json!({"name": "local"}))?;
        session.dispatch_json("env.select", &json!({"name": "local"}))?;
        session.dispatch_json(
            "env.set_var",
            &json!({"key": "named", "value": "fixture-named", "secret": true}),
        )?;
        session.enable_agent_mode();
        session.set_agent_name("bot 1.0");
        session.set_approval_timeout(Duration::from_secs(20));
        Ok(Self { dir, session })
    }

    fn run(&mut self, name: &str) -> Result<Value, EngineError> {
        self.session
            .dispatch_json("request.run", &json!({"path": format!("{name}.bru")}))
    }

    fn last(&self) -> Result<ActivityEntry, Box<dyn std::error::Error>> {
        let dir = AgentDir::new(self.dir.join("agent"));
        Ok(dir.activity(1).pop().ok_or("nothing logged")?)
    }

    /// Answers the next approval as a person does, from another process.
    fn person(&self, approve: bool) -> std::thread::JoinHandle<Option<Approval>> {
        let dir = AgentDir::new(self.dir.join("agent"));
        std::thread::spawn(move || {
            for _ in 0..1000 {
                if let Some(first) = dir.pending().ok()?.first() {
                    let why = (!approve).then(|| String::from("not today"));
                    return dir.decide(&first.id, approve, why).ok();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        })
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const POLICY: &str = r#"{"default": {"approve_methods": ["POST"], "deny_methods": ["DELETE"]}}"#;

#[test]
fn every_request_is_listed_with_its_agent_and_what_was_decided() -> TestResult {
    let mut s = Setup::new("activity_decided", POLICY)?;
    s.run("get")?;
    let allowed = s.last()?;
    assert_eq!(allowed.agent.as_deref(), Some("bot 1.0"));
    assert_eq!(allowed.environment.as_deref(), Some("local"));
    let request = &allowed.requests[0];
    assert_eq!(request.outcome, RequestOutcome::Answered);
    assert_eq!(
        (request.method.as_str(), request.status),
        ("GET", Some(200))
    );
    assert!(request.approvals.is_empty() && request.comparable);

    let person = s.person(true);
    s.run("post")?;
    let answered = person.join().map_err(|_| "person")?.ok_or("no approval")?;
    assert_eq!(answered.agent.as_deref(), Some("bot 1.0"));
    let approved = s.last()?.requests.remove(0);
    assert_eq!(approved.outcome, RequestOutcome::Answered, "{approved:?}");
    assert_eq!(approved.approvals.len(), 1);
    assert_eq!(approved.approvals[0].id, answered.id);

    let person = s.person(false);
    s.run("post")?;
    person.join().map_err(|_| "person")?.ok_or("no denial")?;
    let denied = s.last()?.requests.remove(0);
    assert_eq!(denied.outcome, RequestOutcome::Blocked);
    assert_eq!(
        denied.reason.as_deref(),
        Some("denied by a person: not today")
    );
    assert!(denied.approvals.is_empty());

    s.run("delete")?;
    let blocked = s.last()?.requests.remove(0);
    assert_eq!(blocked.outcome, RequestOutcome::Blocked);
    assert_eq!(
        blocked.reason.as_deref(),
        Some("DELETE is not allowed for agents")
    );
    assert_eq!((blocked.status, blocked.comparable), (None, false));
    Ok(())
}

#[test]
fn a_collection_run_lists_every_request() -> TestResult {
    let mut s = Setup::new(
        "activity_run",
        r#"{"default": {"deny_methods": ["DELETE", "POST"]}}"#,
    )?;
    s.session.dispatch_json("collection.run", &json!({}))?;
    let entry = s.last()?;
    assert_eq!(entry.command, "collection.run");
    let mut outcomes: Vec<(String, RequestOutcome)> = entry
        .requests
        .into_iter()
        .map(|r| (r.method, r.outcome))
        .collect();
    outcomes.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        outcomes,
        [
            (String::from("DELETE"), RequestOutcome::Blocked),
            (String::from("GET"), RequestOutcome::Answered),
            (String::from("POST"), RequestOutcome::Blocked),
        ]
    );
    Ok(())
}

#[test]
fn a_broken_policy_is_the_reason_in_the_log() -> TestResult {
    let mut s = Setup::new("activity_broken", "{")?;
    assert!(s.run("get").is_err());
    let blocked = s.last()?.requests.remove(0);
    assert_eq!(blocked.outcome, RequestOutcome::Blocked);
    assert_eq!(blocked.method, "GET");
    assert!(
        blocked
            .reason
            .is_some_and(|r| r.contains("not a valid policy"))
    );
    Ok(())
}

#[test]
fn a_response_is_compared_with_the_previous_run() -> TestResult {
    let mut s = Setup::new("activity_compare", POLICY)?;
    s.run("get")?;
    let first = s.last()?.requests.remove(0);
    let compare =
        |s: &mut Setup, id: &str| s.session.dispatch_json("agent.compare", &json!({"id": id}));
    let alone = compare(&mut s, &first.id)?;
    assert_eq!(alone["previous"], Value::Null);
    assert_eq!(alone["matches"], false);

    // Neither another request nor a refused one is the previous run.
    let person = s.person(true);
    s.run("post")?;
    person.join().map_err(|_| "person")?;
    s.run("delete")?;
    s.run("get")?;
    let second = s.last()?.requests.remove(0);
    let out = compare(&mut s, &second.id)?;
    assert_eq!(out["previous"]["id"], first.id);
    assert_eq!(out["current"]["agent"], "bot 1.0");
    assert_eq!(
        out["changes"],
        json!([{"path": "res.body.total", "kind": "changed", "before": "1", "after": "3"}])
    );
    // The two tokens, the named secret and the cookie.
    assert_eq!(out["hidden"], 4);

    // Another environment has runs of its own.
    s.session
        .dispatch_json("env.create", &json!({"name": "other"}))?;
    s.session
        .dispatch_json("env.select", &json!({"name": "other"}))?;
    s.run("get")?;
    let third = s.last()?.requests.remove(0);
    assert_eq!(compare(&mut s, &third.id)?["previous"], Value::Null);

    assert!(compare(&mut s, "0-0").is_err());
    assert!(compare(&mut s, "../activity").is_err());
    // An agent in another collection cannot read these responses.
    let elsewhere = s.dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere)?;
    std::fs::write(elsewhere.join("bruno.json"), r#"{"name":"C"}"#)?;
    s.session
        .dispatch_json("collection.open", &json!({"path": elsewhere}))?;
    assert!(compare(&mut s, &second.id).is_err());
    Ok(())
}

#[test]
fn the_agent_folder_holds_no_secret() -> TestResult {
    fn read(dir: &Path, out: &mut String) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                read(&path, out)?;
            } else {
                out.push_str(&std::fs::read_to_string(path)?);
            }
        }
        Ok(())
    }
    let mut s = Setup::new("activity_secrets", POLICY)?;
    s.run("get")?;
    s.run("get")?;
    s.run("delete")?;
    let calls = [
        (
            "env.set_var",
            json!({"key": "pin", "value": "fixture-1", "secret": true}),
        ),
        ("vars.set", json!({"key": "api_key", "value": "fixture-2"})),
        (
            "request.run",
            json!({"path": "get.bru", "vars": {"password": "fixture-3", "id": "7"}}),
        ),
        (
            "request.create",
            json!({"name": "n", "url": "http://h/?token=fixture-4"}),
        ),
        ("nothing", json!({"client_secret": "fixture-5"})),
    ];
    for (id, args) in calls {
        let _ = s.session.dispatch_json(id, &args);
    }
    let mut log = String::new();
    read(&s.dir.join("agent"), &mut log)?;
    assert!(
        log.contains("\"total\":2") && log.contains("nothing"),
        "{log}"
    );
    assert!(!log.contains("fixture"), "{log}");
    Ok(())
}
