//! WebSockets in runs, and ways an agent could try to do more over one than with ordinary
//! requests.

use std::io::Write;
use std::net::TcpStream;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::protocol::{CloseFrame, Role};
use tungstenite::{Message, WebSocket};

use super::*;
use crate::stream_tests::{
    COOKIE, NAMED, PIN, Setup, TestResult, assert_chosen_hidden, assert_clean, choose_secrets,
};

/// Serves one WebSocket whose opening request was read already.
pub(crate) fn serve(
    path: &str,
    key: &str,
    mut stream: TcpStream,
    log: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    if path == "/refuse" {
        return write!(
            stream,
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 6\r\n\r\ngo off"
        );
    }
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\nSet-Cookie: sid={COOKIE}; Path=/\r\n\r\n",
        tungstenite::handshake::derive_accept_key(key.as_bytes())
    )?;
    let mut socket = WebSocket::from_raw_socket(stream, Role::Server, None);
    let mut send = |text: &str| {
        socket
            .send(Message::text(text))
            .map_err(std::io::Error::other)
    };
    let mut reason = String::new();
    match path {
        "/halves" => {
            send(&NAMED[..10])?;
            send(&NAMED[10..])?;
            send(&json!({"t": COOKIE[..14]}).to_string())?;
            send("{\"other\": true}")?;
            send(&json!({"t": COOKIE[14..]}).to_string())?;
            send("482")?;
            send("{\"ok\": 1}")?;
            reason = String::from("915");
        }
        "/half" => {
            send("1")?;
            send(&NAMED[..10])?;
            std::thread::sleep(Duration::from_secs(60));
        }
        "/token" => send("{\"access_token\":\"fixture-access\",\"token_type\":\"Bearer\"}")?,
        "/endless" => loop {
            send("0123456789")?;
        },
        // Sends everything back, until it is told to stop.
        _ => {
            while let Ok(Message::Text(text)) = socket.read() {
                if let Ok(mut log) = log.lock() {
                    log.push(text.to_string());
                }
                if text.as_str() == "stop" {
                    break;
                }
                socket
                    .send(Message::Text(text))
                    .map_err(std::io::Error::other)?;
            }
        }
    }
    let _ = socket.close(Some(CloseFrame {
        code: 1000.into(),
        reason: reason.into(),
    }));
    while socket.read().is_ok() {}
    Ok(())
}

/// Writes a WebSocket request to `path` of the server, with `messages`.
fn request(s: &mut Setup, path: &str, messages: &[&str], more: &str) -> TestResult {
    let messages: String = messages
        .iter()
        .map(|m| format!("\nbody:ws {{\n  type: text\n  content: '''\n    {m}\n  '''\n}}\n"))
        .collect();
    std::fs::write(
        s.dir.join("collection/r.bru"),
        format!(
            "meta {{\n  name: r\n  type: ws\n  seq: 1\n}}\n\nws {{\n  url: ws://127.0.0.1:{}{path}\n  \
             body: ws\n  auth: none\n}}\n{messages}{more}",
            s.port
        ),
    )?;
    s.session.dispatch(EngineCommand::ReloadCollection)?;
    Ok(())
}

fn received(s: &Setup) -> Vec<String> {
    s.received.lock().map(|r| r.clone()).unwrap_or_default()
}

/// The approvals that were asked for, whatever became of them.
fn approvals(s: &Setup) -> std::io::Result<Vec<String>> {
    let dir = s.dir.join("agent/approvals");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    std::fs::read_dir(dir)?
        .map(|file| std::fs::read_to_string(file?.path()))
        .collect()
}

#[test]
fn messages_go_out_with_their_variables_and_can_be_checked() -> TestResult {
    let mut s = Setup::new("socket_run", "{}")?;
    request(
        &mut s,
        "/",
        &["{\"n\": {{n}}}", "stop"],
        "\nvars:pre-request {\n  n: 7\n}\n\nvars:post-response {\n  kept: res.body[0].n\n}\n\n\
         assert {\n  res.status: eq 101\n  res.body[0].n: eq 7\n}\n\n\
         tests {\n  test(\"one\", || expect(res.body.contains(\"7\")).to_equal(true));\n}\n",
    )?;
    let out = s.run(json!({}))?;
    assert_eq!(out["error"], Value::Null, "{out}");
    assert_eq!(
        out["response"]["stream"],
        json!({"kind": "messages", "count": 1, "end": "closed"})
    );
    assert_eq!(out["response"]["close"], json!({"code": 1000}));
    assert_eq!(out["response"]["body"], "[\n{\"n\": 7}\n]");
    assert_eq!(out["sent"]["method"], "WS");
    assert_eq!(out["sent"]["body"], "{\"n\": 7}\nstop");
    let checks = out["assertions"].as_array().ok_or("no assertions")?;
    assert!(checks.iter().all(|c| c["passed"] == true), "{out}");
    assert_eq!(received(&s), ["{\"n\": 7}", "stop"]);
    let vars = s.session.dispatch_json("vars.list", &Value::Null)?;
    assert!(vars.to_string().contains("kept"), "{vars}");
    Ok(())
}

#[test]
fn a_person_can_write_messages_while_it_is_open() -> TestResult {
    let mut s = Setup::new("socket_outbox", "{}")?;
    request(&mut s, "/", &["first"], "")?;
    let plan = s.session.plan_run(Path::new("r.bru"), None)?;
    let mut plan = plan;
    let (news, heard) = channel();
    let news = Mutex::new(news);
    plan.live.sink = Some(Arc::new(move |n| {
        if let Ok(news) = news.lock() {
            let _ = news.send(n);
        }
    }));
    let live = plan.live.clone();
    let transport = s.session.transport();
    let running = std::thread::spawn(move || plan.execute(transport.as_ref()));
    let wait_for = |text: &str| -> TestResult {
        loop {
            if let StreamNews::Message(m) = heard.recv_timeout(Duration::from_secs(20))?
                && !m.sent
            {
                assert_eq!(m.text, text);
                return Ok(());
            }
        }
    };
    wait_for("first")?;
    live.send(String::from("pin {{pin}}"));
    wait_for(&format!("pin {PIN}"))?;
    live.send(String::from("stop"));
    let result = running.join().map_err(|_| "the run")?;
    let stream = result.report.response.and_then(|r| r.stream);
    assert_eq!(stream.map(|s| s.end), Some(StreamEnd::Closed));
    Ok(())
}

#[test]
fn a_limited_secret_does_not_leave_in_a_message() -> TestResult {
    let mut s = Setup::new("socket_limited", "{}")?;
    s.session.dispatch_json(
        "env.set_var",
        &json!({"key": "far", "value": "fixture-far-secret", "secret": true}),
    )?;
    let limit = json!({"key": "far", "hosts": ["api.test"]});
    s.session.dispatch_json("secrets.limit", &limit)?;
    let copy = json!({"key": "copy", "value": "fixture-far-secret"});
    s.session.dispatch_json("vars.set", &copy)?;
    for message in ["{{far}}", "{{copy}}", "fixture-far-secret"] {
        request(&mut s, "/", &["ok", message], "")?;
        let out = s.run(json!({}))?;
        assert!(out["error"].to_string().contains("secret 'far'"), "{out}");
    }
    assert_eq!(s.seen(), 0);

    // Nor in one that is written later.
    request(&mut s, "/", &[], "")?;
    let mut plan = s.session.plan_run(Path::new("r.bru"), None)?;
    let refused = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&refused);
    plan.live.sink = Some(Arc::new(move |news| {
        if matches!(news, StreamNews::NotSent(_)) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }));
    for message in ["fixture-far-secret", "fine", "stop"] {
        plan.live.send(message.to_string());
    }
    let _ = plan.execute(s.session.transport().as_ref());
    assert_eq!(refused.load(Ordering::Relaxed), 1);
    assert_eq!(received(&s), ["fine", "stop"]);
    Ok(())
}

#[test]
fn the_policy_counts_a_message_as_a_write() -> TestResult {
    for (policy, sends, why) in [
        (r#""deny_methods": ["POST"]"#, true, "counts as POST"),
        (r#""deny_methods": ["get"]"#, false, "GET is not allowed"),
        (r#""deny_methods": ["DELETE"]"#, true, "no one approved it"),
        (r#""approve_methods": ["PUT"]"#, true, "no one approved it"),
        (r#""approve_methods": ["GET"]"#, false, "no one approved it"),
        (r#""require_approval": true"#, false, "no one approved it"),
        (r#""allow_hosts": ["localhost"]"#, false, "allow_hosts"),
        (r#""max_requests_per_minute": 2"#, true, "rate limit"),
    ] {
        let mut s = Setup::agent("socket_policy", &format!("{{\"default\": {{{policy}}}}}"))?;
        let messages: &[&str] = if sends { &["one {{pin}}", "stop"] } else { &[] };
        request(&mut s, "/", messages, "")?;
        // As it is saved, and with the messages in a draft or put in place of a body.
        let file = std::fs::read_to_string(s.dir.join("collection/r.bru"))?;
        let mut draft = serde_json::to_value(parse_bru_request(&file)?)?;
        draft["method"] = "HEAD".into();
        for args in [json!({}), json!({"request": draft})] {
            let out = s.run(args)?;
            let error = out["error"].as_str().unwrap_or_default();
            assert!(error.contains(why), "{policy}: {out}");
            assert_eq!(out["response"], Value::Null);
        }
        assert_eq!(s.seen(), 0, "{policy}");
        let asked = approvals(&s)?;
        assert_eq!(!asked.is_empty(), why == "no one approved it", "{policy}");
        for approval in asked {
            assert!(!approval.contains(PIN), "{approval}");
            let approval: Value = serde_json::from_str(&approval)?;
            assert_eq!(approval["method"], "WS");
            if sends {
                assert_eq!(approval["messages"], json!(["one [secret:pin]", "stop"]));
            }
        }
    }
    // Without messages it only listens, like a GET request.
    let policy = r#"{"default": {"deny_methods": ["POST", "DELETE"], "approve_methods": ["PUT"],
        "max_requests_per_minute": 1}}"#;
    let mut s = Setup::agent("socket_policy", policy)?;
    request(&mut s, "/half", &[], "")?;
    let out = s.run(json!({"max_events": 1}))?;
    assert_eq!(out["response"]["body"], "[\n1\n]", "{out}");
    let out = s.run(json!({}))?;
    assert!(out["error"].to_string().contains("rate limit"), "{out}");
    Ok(())
}

#[test]
fn one_approval_covers_what_it_shows_and_nothing_else() -> TestResult {
    let policy = r#"{"default": {"approve_methods": ["POST"]}}"#;
    let mut s = Setup::agent("socket_approved", policy)?;
    s.session.set_approval_timeout(Duration::from_secs(20));
    request(&mut s, "/", &["one", "stop"], "")?;
    let dir = AgentDir::new(s.dir.join("agent"));
    let person = std::thread::spawn(move || {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if let Some(first) = dir.pending().unwrap_or_default().first() {
                let _ = dir.decide(&first.id, true, None);
                return first.messages.clone();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Vec::new()
    });
    // Whatever stands in the outbox was never shown.
    let mut plan = s.session.plan_run(Path::new("r.bru"), None)?;
    plan.live.send(String::from("hidden"));
    let heard = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&heard);
    plan.live.sink = Some(Arc::new(move |_| {
        count.fetch_add(1, Ordering::Relaxed);
    }));
    let result = plan.execute(s.session.transport().as_ref());
    assert_eq!(person.join().map_err(|_| "person")?, ["one", "stop"]);
    assert_eq!(result.report.error, None);
    assert_eq!(result.report.policy.approvals.len(), 1);
    assert_eq!(received(&s), ["one", "stop"]);
    assert_eq!(heard.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn an_agent_cannot_hide_a_message_behind_a_secret_it_chose() -> TestResult {
    let policy = r#"{"default": {"approve_methods": ["POST"]}}"#;
    let mut s = Setup::agent("socket_chosen", policy)?;
    s.session.set_approval_timeout(Duration::from_secs(20));
    choose_secrets(&mut s)?;
    request(
        &mut s,
        "/",
        &["{{chosen}} {{named}}", "fixture-written-secret", "stop"],
        "\nscript:post-response {\n  for text in res.body {\n    \
         for part in text.split(\"-\") { print(part + \".\"); }\n  }\n}\n",
    )?;
    let agent_dir = s.dir.join("agent");
    let person = std::thread::spawn(move || {
        // Both have another collection open, or none, and know no secret of this one.
        let mut other = EngineSession::default();
        other.set_agent_dir(agent_dir.clone());
        other.enable_agent_mode();
        let mut person = EngineSession::default();
        person.set_agent_dir(agent_dir);
        let list = |session: &mut EngineSession| {
            let shown = session.dispatch_json("agent.approvals", &json!({}));
            shown.map(|v| v["approvals"][0].clone()).unwrap_or_default()
        };
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            let shown = list(&mut person);
            if !shown.is_null() {
                let agents = list(&mut other);
                let _ = person.dispatch_json("agent.approve", &json!({"id": shown["id"]}));
                return (shown, agents);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        (Value::Null, Value::Null)
    });
    let out = s.run(json!({}))?;
    let (shown, agents) = person.join().map_err(|_| "person")?;
    assert_eq!(out["error"], Value::Null, "{out}");
    // The person sees what the agent chose, and no secret of their own.
    assert_eq!(
        shown["messages"],
        json!([
            "fixture-chosen-secret [secret:named]",
            "fixture-written-secret",
            "stop"
        ])
    );
    assert_eq!(shown["url"], format!("ws://127.0.0.1:{}/", s.port));
    // An agent sees none of it, whichever collection it has open.
    assert_eq!(agents["id"], shown["id"]);
    assert!(!agents.to_string().contains("fixture-"), "{agents}");
    assert_chosen_hidden(&mut s, &out)
}

#[test]
fn messages_are_no_false_change_where_a_secret_is_not_known() -> TestResult {
    let mut s = Setup::new("socket_unknown", "{}")?;
    let mine = format!("key {NAMED}");
    request(&mut s, "/", &[&mine, "1", "stop"], "")?;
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
    request(&mut s, "/", &[&mine, "2", "stop"], "")?;
    let diff = s.session.dispatch_json("request.diff", &path)?;
    assert_eq!(diff["matches"], false, "{diff}");
    Ok(())
}

#[test]
fn an_answer_without_a_socket_is_an_error_and_goes_nowhere() -> TestResult {
    let policy = r#"{"default": {"allow_hosts": ["127.0.0.1"]}}"#;
    let mut s = Setup::agent("socket_redirect", policy)?;
    let port = s.port;
    let to = format!("/redirect?ws://127.0.0.1:{port}/");
    request(&mut s, &to, &["x"], "")?;
    let out = s.run(json!({}))?;
    assert!(
        out["error"].to_string().contains("does not follow"),
        "{out}"
    );
    assert_eq!((s.seen(), received(&s).len()), (1, 0));
    request(&mut s, "/refuse", &["x"], "")?;
    let out = s.run(json!({}))?;
    assert!(out["error"].to_string().contains("answered 403"), "{out}");
    assert_eq!(out["response"]["body"], "go off");
    Ok(())
}

#[test]
fn a_secret_in_pieces_reaches_no_agent_script_or_log() -> TestResult {
    let mut s = Setup::agent("socket_halves", "{}")?;
    request(
        &mut s,
        "/halves",
        &[],
        "\nvars:post-response {\n  kept: res.body\n}\n\n\
         assert {\n  res.body: contains nothing\n}\n\n\
         script:post-response {\n  for part in res.body { print(part); }\n}\n",
    )?;
    let report = s.run(json!({}))?;
    assert_eq!(report["script_errors"], json!([]), "{report}");
    let out = report.to_string();
    for label in ["[secret:named]", "[secret:cookie:sid]", "[secret:pin]"] {
        assert!(out.contains(label), "{label}: {out}");
    }
    assert_clean(&out);
    assert_eq!(report["response"]["stream"]["count"], 7);
    let body = report["response"]["body"].as_str().unwrap_or_default();
    assert!(serde_json::from_str::<Vec<Value>>(body).is_ok(), "{body}");
    for (command, args) in [("vars.list", Value::Null), ("history.list", Value::Null)] {
        assert_clean(&s.session.dispatch_json(command, &args)?.to_string());
    }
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
fn an_echo_of_a_secret_that_was_sent_is_hidden() -> TestResult {
    let mut s = Setup::agent("socket_echo", "{}")?;
    // The value is cut where the agent likes, by a server that sends it back.
    request(&mut s, "/", &["{{named}}", "stop"], "")?;
    let out = s.run(json!({}))?;
    assert_eq!(received(&s), [NAMED, "stop"]);
    assert_clean(&out.to_string());
    request(&mut s, "/token", &[], "")?;
    let out = s.run(json!({}))?.to_string();
    assert!(!out.contains("fixture-access"), "{out}");
    Ok(())
}

#[test]
fn a_snapshot_has_no_secret_in_pieces() -> TestResult {
    let mut s = Setup::new("socket_snapshot", "{}")?;
    request(&mut s, "/halves", &[], "")?;
    let path = json!({"path": "r.bru"});
    s.session.dispatch_json("request.snapshot", &path)?;
    let file = s.dir.join("collection").join(SNAPSHOT_DIR).join("r.json");
    let text = std::fs::read_to_string(file)?;
    for piece in [&NAMED[..10], &NAMED[10..], &COOKIE[..14], &COOKIE[14..]] {
        assert!(!text.contains(piece), "{piece} in {text}");
    }
    let diff = s.session.dispatch_json("request.diff", &path)?;
    assert_eq!(diff["matches"], true, "{diff}");
    Ok(())
}

#[test]
fn a_socket_always_ends_and_shows_no_half_of_a_secret() -> TestResult {
    let mut s = Setup::agent("socket_cut", "{}")?;
    request(&mut s, "/half", &[], "")?;
    for (limit, end) in [
        (json!({"max_events": 2}), "count_limit"),
        (json!({"max_seconds": 1}), "time_limit"),
    ] {
        let started = Instant::now();
        let out = s.run(limit)?;
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(out["response"]["stream"]["end"], end);
        assert_eq!(out["response"]["body"], "[\n1,\n\"[secret:named]\"\n]");
    }
    request(&mut s, "/endless", &[], "")?;
    let out = s.run(json!({}))?;
    assert_eq!(out["response"]["stream"]["count"], MAX_STREAM_COUNT);
    Ok(())
}
