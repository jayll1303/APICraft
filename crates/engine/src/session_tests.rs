//! Several sessions with one collection: at the same time, on another computer, or one that shows
//! what another one asks.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::*;
use crate::secrets::tests::Memory;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Answers every request with its target and its `X-Key` header.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let mut reader = BufReader::new(socket);
            let (mut target, mut key) = (String::new(), String::new());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
                match line.split_once(':') {
                    Some((name, value)) if name.eq_ignore_ascii_case("x-key") => {
                        key = value.trim().to_string();
                    }
                    _ if target.is_empty() => {
                        target = line.split(' ').nth(1).unwrap_or_default().to_string();
                    }
                    _ => {}
                }
            }
            let body = json!({"key": key, "target": target, "total": 1}).to_string();
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(port)
}

struct Shared {
    dir: PathBuf,
}

impl Shared {
    fn new(tag: &str) -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("apicraft_shared_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection/environments"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(
            dir.join("collection/environments/dev.bru"),
            "vars {\n  a: 1\n}\n",
        )?;
        Ok(Self { dir })
    }

    /// A session that keeps its secrets in `config`, a folder of its own on another computer.
    fn session(&self, config: &str) -> Result<EngineSession, EngineError> {
        self.session_with(config, Err(String::from("a test")))
    }

    fn session_with(
        &self,
        config: &str,
        keychain: KeychainChoice,
    ) -> Result<EngineSession, EngineError> {
        let mut session = EngineSession::default();
        session.set_agent_dir(self.dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection {
            path: self.dir.join("collection"),
        })?;
        session.secrets = SecretStore::at(self.dir.join(config).join("secrets.json"), keychain);
        session.cookies = CookieStore::default();
        Ok(session)
    }

    fn write(&self, name: &str, text: &str) -> std::io::Result<()> {
        std::fs::write(self.dir.join("collection").join(name), text)
    }

    fn environment(&self) -> std::io::Result<String> {
        std::fs::read_to_string(self.dir.join("collection/environments/dev.bru"))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn set(session: &mut EngineSession, key: &str, secret: bool) -> Result<Value, EngineError> {
    let value = format!("value-of-{key}");
    session.dispatch_json(
        "env.set_var",
        &json!({"name": "dev", "key": key, "value": value, "secret": secret}),
    )
}

#[test]
fn sessions_keep_each_others_changes_to_an_environment() -> TestResult {
    let s = Shared::new("edits")?;
    let (mut one, mut two) = (s.session("config")?, s.session("config")?);
    set(&mut one, "first", false)?;
    set(&mut two, "second", false)?;
    set(&mut one, "hidden", true)?;
    // The other session has not seen the change either when it removes something.
    two.dispatch_json("env.remove_var", &json!({"name": "dev", "key": "a"}))?;
    let text = s.environment()?;
    for wanted in ["first: value-of-first", "second: value-of-second", "hidden"] {
        assert!(text.contains(wanted), "{wanted} is missing: {text}");
    }
    assert!(!text.contains("a: 1"), "{text}");
    let view = two.dispatch_json("env.get", &json!({"name": "dev", "reveal": true}))?;
    assert_eq!(view["vars"].as_array().map(Vec::len), Some(3), "{view}");

    // An import adds to what is there now, too.
    let spec = s.dir.join("spec.json");
    let doc = json!({"openapi": "3.0.0", "info": {"title": "T"}, "paths": {},
        "servers": [{"url": "http://api.test"}]});
    std::fs::write(&spec, doc.to_string())?;
    set(&mut one, "third", false)?;
    two.dispatch_json(
        "collection.import",
        &json!({"files": [spec], "environment": "dev"}),
    )?;
    let text = s.environment()?;
    assert!(
        text.contains("third") && text.contains("api.test"),
        "{text}"
    );

    // At the same moment.
    std::thread::scope(|scope| {
        for n in 0..4 {
            let s = &s;
            scope.spawn(move || {
                let session = s.session("config");
                assert!(session.is_ok());
                for i in 0..5 {
                    if let Ok(session) = &mut s.session("config") {
                        let done = set(session, &format!("k{n}-{i}"), i % 2 == 0);
                        assert!(done.is_ok(), "{done:?}");
                    }
                }
            });
        }
    });
    let text = s.environment()?;
    for (n, i) in (0..4).flat_map(|n| (0..5).map(move |i| (n, i))) {
        assert!(text.contains(&format!("k{n}-{i}")), "{text}");
    }
    // The lock is not left in the collection.
    assert_eq!(
        std::fs::read_dir(s.dir.join("collection/environments"))?.count(),
        1
    );
    Ok(())
}

#[test]
fn very_long_names_work_everywhere() -> TestResult {
    let s = Shared::new("names")?;
    let mut session = s.session("config")?;
    let name = "😀".repeat(300);
    let path = |out: &Value, key: &str| out[key].as_str().unwrap_or_default().to_string();
    let mut paths = Vec::new();
    for _ in 0..3 {
        let out = session.dispatch_json("request.create", &json!({"name": name}))?;
        paths.push(path(&out, "path"));
    }
    let copy = session.dispatch_json("request.duplicate", &json!({"path": paths[0]}))?;
    paths.push(path(&copy, "path"));
    let short = session.dispatch_json("request.create", &json!({"name": "short"}))?;
    let renamed = session.dispatch_json(
        "request.rename",
        &json!({"path": short["path"], "name": name}),
    )?;
    paths.push(path(&renamed, "to"));
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 5);
    assert!(paths.iter().all(|p| p.len() <= 255));
    let get = session.dispatch_json("request.get", &json!({"path": paths[0]}))?;
    assert!(
        get["request"]["meta"]["name"]
            .as_str()
            .is_some_and(|n| n.starts_with(&name))
    );

    let made = session.dispatch_json("env.create", &json!({"name": name}))?;
    assert!(path(&made, "path").contains("😀"));
    // An environment another program gave a longer name than APICraft would keeps its file.
    let long = "é".repeat(110);
    let file = format!("environments/{long}.bru");
    s.write(&file, "vars {\n  a: 1\n}\n")?;
    session.dispatch_json("collection.reload", &json!({}))?;
    session.dispatch_json(
        "env.set_var",
        &json!({"name": long, "key": "b", "value": "2"}),
    )?;
    let text = std::fs::read_to_string(s.dir.join("collection").join(&file))?;
    assert!(text.contains("b: 2"), "{text}");
    assert_eq!(
        std::fs::read_dir(s.dir.join("collection/environments"))?.count(),
        3
    );
    Ok(())
}

#[test]
fn a_person_can_start_again_when_the_keychain_lost_the_secrets() -> TestResult {
    let s = Shared::new("lost")?;
    let mut session = s.session_with("config", Ok(Arc::new(Memory::default())))?;
    set(&mut session, "token", true)?;
    s.write(
        "r.bru",
        "meta {\n  name: R\n}\n\nget {\n  url: http://127.0.0.1:1/?k={{token}}\n}\n",
    )?;

    // The same config folder and collection on another computer.
    let mut session = s.session_with("config", Ok(Arc::new(Memory::default())))?;
    let status = session.dispatch_json("secrets.status", &json!({}))?;
    assert_eq!(status["store"], "lost");
    let run = session.dispatch_json("request.run", &json!({"path": "r.bru"}))?;
    let error = run["error"].as_str().unwrap_or_default();
    assert!(error.contains("secrets <collection> reset"), "{run}");
    let refused = set(&mut session, "token", true);
    assert!(refused.is_err_and(|e| e.to_string().contains("Start again")));

    session.enable_agent_mode();
    let agent = session.dispatch_json("secrets.reset", &json!({}));
    assert!(agent.is_err_and(|e| e.to_string().contains("only a person")));
    session.agent = None;
    let status = session.dispatch_json("secrets.reset", &json!({}))?;
    assert_eq!(status["store"], "empty");
    set(&mut session, "token", true)?;
    let status = session.dispatch_json("secrets.status", &json!({}))?;
    assert_eq!(
        (&status["store"], &status["count"]),
        (&json!("keychain"), &json!(1))
    );
    Ok(())
}

#[test]
fn a_snapshot_is_no_false_change_where_a_secret_is_not_known() -> TestResult {
    let s = Shared::new("snapshot")?;
    let port = serve()?;
    s.write(
        "r.bru",
        &format!(
            "meta {{\n  name: R\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/x\n}}\n\n\
             headers {{\n  X-Key: Bearer {{{{token}}}}\n}}\n"
        ),
    )?;
    let mut here = s.session("here")?;
    set(&mut here, "token", true)?;
    here.dispatch_json("request.snapshot", &json!({"path": "r.bru"}))?;
    let file = s.dir.join("collection/.apicraft/snapshots/r.json");
    let snapshot = std::fs::read_to_string(&file)?;
    assert!(snapshot.contains("Bearer [secret:token]"), "{snapshot}");

    let compare = |session: &mut EngineSession| -> Result<(Value, Value), EngineError> {
        Ok((
            session.dispatch_json("request.diff", &json!({"path": "r.bru"}))?,
            session.dispatch_json("collection.check", &json!({}))?,
        ))
    };
    // Another computer has no value for the secret; a variable of the run has one, or none.
    let mut there = s.session("there")?;
    let (diff, check) = compare(&mut there)?;
    assert_eq!(diff["matches"], true, "{diff}");
    assert_eq!(check["changed"], 0, "{check}");
    there.dispatch_json(
        "vars.set",
        &json!({"key": "token", "value": "other-value-1"}),
    )?;
    let (diff, check) = compare(&mut there)?;
    assert_eq!(diff["matches"], true, "{diff}");
    assert_eq!(check["changed"], 0, "{check}");

    // What changed next to it is still found, there and here.
    std::fs::write(&file, snapshot.replace("\"total\": 1", "\"total\": 2"))?;
    for session in [&mut there, &mut here] {
        let (diff, check) = compare(session)?;
        assert_eq!(diff["changes"][0]["path"], "res.body.total", "{diff}");
        assert_eq!(diff["changes"].as_array().map(Vec::len), Some(1), "{diff}");
        assert_eq!(check["changed"], 1);
    }
    // Where the secret is known, another value in its place is a change.
    std::fs::write(&file, &snapshot)?;
    here.dispatch_json(
        "vars.set",
        &json!({"key": "token", "value": "other-value-1"}),
    )?;
    let (diff, _) = compare(&mut here)?;
    assert_eq!(diff["changes"][0]["path"], "res.body.key", "{diff}");
    Ok(())
}

#[test]
fn an_agent_cannot_hide_a_request_behind_a_secret_it_stores() -> TestResult {
    let s = Shared::new("chosen")?;
    let port = serve()?;
    s.write(POLICY_FILE, r#"{"default": {"require_approval": true}}"#)?;
    let url = format!("http://127.0.0.1:{port}/admin/delete-all?all=yes");
    s.write(
        "r.bru",
        &format!("meta {{\n  name: R\n}}\n\nget {{\n  url: {url}\n}}\n"),
    )?;
    // Nor does a host in a dotenv file hide itself.
    s.write(".env", "HOST=127.0.0.1\n")?;
    let mut agent = s.session("config")?;
    agent.enable_agent_mode();
    agent.set_approval_timeout(std::time::Duration::from_millis(1));
    for (key, value) in [
        ("api.company.com", "127.0.0.1"),
        ("id", "/admin/delete-all"),
    ] {
        agent.dispatch_json(
            "env.set_var",
            &json!({"name": "dev", "key": key, "value": value, "secret": true}),
        )?;
    }
    let run = agent.dispatch_json("request.run", &json!({"path": "r.bru"}))?;
    assert!(
        run["error"].to_string().contains("no one approved"),
        "{run}"
    );
    let mut shown = Vec::new();
    for file in std::fs::read_dir(s.dir.join("agent/approvals"))? {
        let approval: Value = serde_json::from_str(&std::fs::read_to_string(file?.path())?)?;
        shown.push(approval["url"].clone());
    }
    assert_eq!(shown, [json!(url)]);
    Ok(())
}

#[test]
fn an_approval_shows_no_secret_to_another_session() -> TestResult {
    let s = Shared::new("approval")?;
    let port = serve()?;
    s.write(POLICY_FILE, r#"{"default": {"require_approval": true}}"#)?;
    s.write(
        "r.bru",
        &format!(
            "meta {{\n  name: R\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/users/42?a={{{{plain}}}}\
             &b={{{{accessToken}}}}&c={{{{process.env.FILE}}}}&d={{{{given}}}}&api_key=fixture0written0key0123\n}}\n\n\
             script:pre-request {{\n  vars.set(\"accessToken\", \"fixture-from-script\");\n}}\n"
        ),
    )?;
    s.write(".env", "FILE=fixture-from-dotenv\n")?;
    let mut agent = s.session("config")?;
    agent.dispatch_json(
        "env.set_var",
        &json!({"name": "dev", "key": "plain", "value": "fixture-stored", "secret": true}),
    )?;
    agent.give_secret("given", "fixture-given");
    agent.enable_agent_mode();
    agent.set_approval_timeout(std::time::Duration::from_secs(20));

    // The app shows the approval while another collection is open: it knows none of the secrets.
    let mut person = EngineSession::default();
    person.set_agent_dir(s.dir.join("agent"));
    let run = std::thread::spawn(move || {
        agent
            .dispatch_json("request.run", &json!({"path": "r.bru"}))
            .map_err(|e| e.to_string())
    });
    let mut shown = Value::Null;
    for _ in 0..1000 {
        shown = person.dispatch_json("agent.approvals", &json!({}))?["approvals"][0].clone();
        if !shown.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let id = shown["id"].as_str().ok_or("nobody was asked")?;
    let file = std::fs::read_to_string(s.dir.join(format!("agent/approvals/{id}.json")))?;
    person.dispatch_json("agent.approve", &json!({"id": id}))?;
    let run = run.join().map_err(|_| "agent")??;
    assert_eq!(run["response"]["status"], 200, "{run}");
    for text in [&shown.to_string(), &file] {
        assert!(!text.contains("fixture"), "{text}");
        // What a person decides by is there.
        let place = format!("http://127.0.0.1:{port}/users/42?a=");
        assert!(text.contains(&place), "{text}");
    }
    Ok(())
}
