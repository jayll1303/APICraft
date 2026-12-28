use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;

use serde_json::json;

use super::*;

/// A one-connection-per-response HTTP server that answers each request with the next body and
/// records the requests it saw.
fn serve(
    responses: Vec<(u16, &'static str)>,
) -> Result<(u16, thread::JoinHandle<Vec<String>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = thread::spawn(move || {
        let mut seen = Vec::new();
        for (status, body) in responses {
            let Ok((socket, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(socket);
            let mut head = String::new();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body_buf = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body_buf);
            head.push_str(&String::from_utf8_lossy(&body_buf));
            seen.push(head);
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut socket = reader.into_inner();
            let _ = socket.write_all(resp.as_bytes());
        }
        seen
    });
    Ok((port, handle))
}

fn temp_collection(tag: &str, port: u16) -> Result<PathBuf, std::io::Error> {
    let tmp = std::env::temp_dir().join(format!("apicraft_engine_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("environments"))?;
    std::fs::create_dir_all(tmp.join("auth"))?;
    std::fs::write(tmp.join("bruno.json"), r#"{"name": "Engine Suite"}"#)?;
    std::fs::write(
        tmp.join("environments/local.bru"),
        format!("vars {{\n  baseUrl: http://127.0.0.1:{port}\n}}\n"),
    )?;
    std::fs::write(
        tmp.join("collection.bru"),
        "headers {\n  X-Suite: engine\n}\n",
    )?;
    std::fs::write(
        tmp.join("auth/login.bru"),
        "meta {\n  name: Login\n  type: http\n  seq: 1\n}\n\npost {\n  url: {{baseUrl}}/login\n  body: json\n  auth: none\n}\n\nbody:json {\n  {\"user\": \"ada\"}\n}\n\nvars:post-response {\n  token: res.body.token\n}\n\nassert {\n  res.status: eq 200\n  res.body.token: isString\n}\n\ntests {\n  test(\"has token\", || expect(res.body.token == \"t-1\"));\n}\n",
    )?;
    std::fs::write(
        tmp.join("auth/me.bru"),
        "meta {\n  name: Me\n  type: http\n  seq: 2\n}\n\nget {\n  url: {{baseUrl}}/me\n  body: none\n  auth: bearer\n}\n\nauth:bearer {\n  token: {{token}}\n}\n\nscript:pre-request {\n  req.set_header(\"X-Trace\", \"trace-\" + vars.get(\"token\"));\n}\n\nassert {\n  res.body.name: eq Ada\n}\n",
    )?;
    Ok(tmp)
}

#[test]
fn runs_collection_with_vars_scripts_assertions_and_inheritance()
-> Result<(), Box<dyn std::error::Error>> {
    let (port, server) = serve(vec![
        (200, r#"{"token":"t-1"}"#),
        (200, r#"{"name":"Ada"}"#),
    ])?;
    let tmp = temp_collection("runner", port)?;

    let mut session = EngineSession::default();
    session.dispatch(EngineCommand::OpenCollection { path: tmp.clone() })?;
    let out = session.dispatch(EngineCommand::RunCollection {
        folder: None,
        stop_on_failure: false,
    })?;
    let CommandOutput::CollectionRun(report) = out else {
        return Err("expected collection run".into());
    };
    assert_eq!(report.entries.len(), 2, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");
    assert_eq!(
        session.runtime_vars().get("token").map(String::as_str),
        Some("t-1")
    );

    let seen = server.join().map_err(|_| "server thread")?;
    assert!(seen[0].contains("POST /login"));
    assert!(seen[0].to_ascii_lowercase().contains("x-suite: engine"));
    assert!(seen[0].contains(r#"{"user": "ada"}"#));
    assert!(
        seen[1].contains("authorization: Bearer t-1")
            || seen[1].contains("Authorization: Bearer t-1")
    );
    assert!(seen[1].to_ascii_lowercase().contains("x-trace: trace-t-1"));
    assert_eq!(session.history().len(), 2);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn json_channel_creates_edits_and_deletes_requests() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("json", 9)?;
    let mut s = EngineSession::default();
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;

    let created = s.dispatch_json(
        "request.create",
        &json!({"name": "List users", "folder": "auth", "method": "post", "url": "{{baseUrl}}/users"}),
    )?;
    assert_eq!(created["kind"], "written");
    assert_eq!(created["path"], "auth/List users.bru");

    let got = s.dispatch_json("request.get", &json!({"path": "auth/List users.bru"}))?;
    assert_eq!(got["request"]["method"], "POST");
    assert_eq!(got["request"]["meta"]["seq"], 3);

    let mut request = got["request"].clone();
    request["body"] = json!({"mode": "json", "content": "{\"a\": 1}"});
    request["headers"] = json!([{"key": "X-A", "value": "1"}]);
    s.dispatch_json(
        "request.save",
        &json!({"path": "auth/List users.bru", "request": request}),
    )?;
    let text = std::fs::read_to_string(tmp.join("auth/List users.bru"))?;
    assert!(text.contains("body:json {"));
    assert!(text.contains("X-A: 1"));

    let renamed = s.dispatch_json(
        "request.rename",
        &json!({"path": "auth/List users.bru", "name": "All users"}),
    )?;
    assert_eq!(renamed["to"], "auth/All users.bru");
    assert!(!tmp.join("auth/List users.bru").exists());

    let curl = s.dispatch_json("request.curl", &json!({"path": "auth/All users.bru"}))?;
    assert!(
        curl["command"]
            .as_str()
            .is_some_and(|c| c.contains("http://127.0.0.1:9/users"))
    );

    s.dispatch_json("request.delete", &json!({"path": "auth/All users.bru"}))?;
    assert!(!tmp.join("auth/All users.bru").exists());

    assert!(
        s.dispatch_json("request.delete", &json!({"path": "../outside.bru"}))
            .is_err()
    );
    assert!(
        s.dispatch_json("request.save", &json!({"path": "../x.bru", "request": {}}))
            .is_err()
    );
    assert!(matches!(
        s.dispatch_json("nope.nope", &json!({})),
        Err(EngineError::UnknownCommand(_))
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn environments_keep_secrets_out_of_the_collection() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("env", 9)?;
    let config = tmp.join(".config-test");
    let mut s = EngineSession::default();
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    // Keep this test's secrets in the temp folder, not the user's config folder.
    s.secrets = store_at(&config);

    s.dispatch_json(
        "env.set_var",
        &json!({"key": "apiKey", "value": "hunter2", "secret": true}),
    )?;
    s.dispatch_json("env.set_var", &json!({"key": "region", "value": "eu"}))?;
    let file = std::fs::read_to_string(tmp.join("environments/local.bru"))?;
    assert!(file.contains("region: eu"));
    assert!(file.contains("apiKey"));
    assert!(!file.contains("hunter2"));

    let masked = s.dispatch_json("env.get", &json!({}))?;
    let shown = masked["vars"].to_string();
    assert!(shown.contains(MASK) && !shown.contains("hunter2"));
    assert_eq!(
        s.active_vars().get("apiKey").map(String::as_str),
        Some("hunter2")
    );

    s.dispatch_json("env.create", &json!({"name": "prod"}))?;
    let list = s.dispatch_json("env.list", &json!({}))?;
    assert_eq!(list["environments"], json!(["local", "prod"]));
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

fn store_at(config: &Path) -> SecretStore {
    SecretStore::at(config.join("secrets.json"), Err(String::from("a test")))
}

#[test]
fn network_errors_are_reports_not_failures() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("neterr", 1)?;
    let mut s = EngineSession::default();
    s.dispatch(EngineCommand::OpenCollection { path: tmp.clone() })?;
    let out = s.dispatch(EngineCommand::RunRequest {
        relative_path: PathBuf::from("auth/login.bru"),
        draft: None,
        vars: BTreeMap::new(),
        limits: StreamLimits::default(),
    })?;
    let CommandOutput::Response(report) = out else {
        return Err("expected response".into());
    };
    assert!(report.error.is_some());
    assert!(!report.passed());
    assert!(report.sent.is_some());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

const MOVABLE: &str = "meta {\n  name: A\n  type: http\n  seq: 7\n}\n\nget {\n  url: http://127.0.0.1:9/a\n  body: none\n  auth: none\n}\n\nscript:pre-request {\n  // kept verbatim, even though APICraft does not model it\n  bru.setVar(\"x\", 1);\n}\n";

/// A collection with `a.bru` at the root and an empty folder `sub`.
fn movable_collection(tag: &str) -> Result<(PathBuf, EngineSession), Box<dyn std::error::Error>> {
    let tmp = std::env::temp_dir().join(format!("apicraft_move_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("sub"))?;
    std::fs::create_dir_all(tmp.join("environments"))?;
    std::fs::write(tmp.join("bruno.json"), r#"{"name": "Move Suite"}"#)?;
    std::fs::write(tmp.join("a.bru"), MOVABLE)?;
    let mut s = EngineSession::default();
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    Ok((tmp, s))
}

#[test]
fn move_is_in_the_catalog() {
    assert!(command_spec("request.move").is_some());
}

#[test]
fn move_puts_a_request_into_a_folder_and_back_to_the_root() -> Result<(), Box<dyn std::error::Error>>
{
    let (tmp, mut s) = movable_collection("there_and_back")?;
    let moved = s.dispatch_json("request.move", &json!({"path": "a.bru", "folder": "sub"}))?;
    assert_eq!(moved["kind"], "moved");
    assert_eq!(moved["from"], "a.bru");
    assert_eq!(moved["to"], "sub/a.bru");
    assert!(tmp.join("sub/a.bru").exists());
    assert!(!tmp.join("a.bru").exists());
    let got = s.dispatch_json("request.get", &json!({"path": "sub/a.bru"}))?;
    assert_eq!(got["request"]["meta"]["seq"], 7);

    let back = s.dispatch_json("request.move", &json!({"path": "sub/a.bru", "folder": ""}))?;
    assert_eq!(back["to"], "a.bru");
    assert!(tmp.join("a.bru").exists());
    assert!(!tmp.join("sub/a.bru").exists());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn move_keeps_the_file_bytes() -> Result<(), Box<dyn std::error::Error>> {
    let (tmp, mut s) = movable_collection("bytes")?;
    let before = std::fs::read(tmp.join("a.bru"))?;
    s.dispatch(EngineCommand::MoveRequest {
        relative_path: PathBuf::from("a.bru"),
        folder: PathBuf::from("sub"),
    })?;
    assert_eq!(std::fs::read(tmp.join("sub/a.bru"))?, before);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn move_picks_a_free_name_when_the_target_has_one() -> Result<(), Box<dyn std::error::Error>> {
    let (tmp, mut s) = movable_collection("collision")?;
    let occupant = MOVABLE.replace("name: A", "name: Other");
    std::fs::write(tmp.join("sub/a.bru"), &occupant)?;
    s.dispatch_json("collection.reload", &json!({}))?;

    let moved = s.dispatch_json("request.move", &json!({"path": "a.bru", "folder": "sub"}))?;
    assert_eq!(moved["to"], "sub/a (2).bru");
    assert_eq!(std::fs::read_to_string(tmp.join("sub/a.bru"))?, occupant);
    assert_eq!(std::fs::read_to_string(tmp.join("sub/a (2).bru"))?, MOVABLE);
    assert!(!tmp.join("a.bru").exists());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn move_into_the_same_folder_changes_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let (tmp, mut s) = movable_collection("same")?;
    let out = s.dispatch(EngineCommand::MoveRequest {
        relative_path: PathBuf::from("a.bru"),
        folder: PathBuf::new(),
    })?;
    let CommandOutput::Moved { from, to } = out else {
        return Err("expected moved".into());
    };
    assert_eq!(from, to);
    assert_eq!(std::fs::read_to_string(tmp.join("a.bru"))?, MOVABLE);
    assert!(!tmp.join("a (2).bru").exists());
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn move_refuses_unknown_folders_and_paths_outside_the_collection()
-> Result<(), Box<dyn std::error::Error>> {
    let (tmp, mut s) = movable_collection("refuse")?;
    let attempt = |s: &mut EngineSession, args: serde_json::Value| {
        s.dispatch_json("request.move", &args).map(|_| ())
    };

    let unknown = attempt(&mut s, json!({"path": "a.bru", "folder": "nope"}));
    assert!(
        matches!(unknown, Err(EngineError::InvalidArgs(ref m)) if m.contains("folder not found"))
    );
    let envs = attempt(&mut s, json!({"path": "a.bru", "folder": "environments"}));
    assert!(matches!(envs, Err(EngineError::InvalidArgs(_))));
    let escape = attempt(&mut s, json!({"path": "a.bru", "folder": "../x"}));
    assert!(matches!(escape, Err(EngineError::InvalidPath(_))));
    let outside = attempt(&mut s, json!({"path": "../a.bru", "folder": "sub"}));
    assert!(outside.is_err());
    let missing = attempt(&mut s, json!({"path": "a.bru"}));
    assert!(matches!(missing, Err(EngineError::InvalidArgs(_))));
    let mut closed = EngineSession::default();
    let no_collection = attempt(&mut closed, json!({"path": "a.bru", "folder": "sub"}));
    assert!(matches!(no_collection, Err(EngineError::NoCollectionOpen)));

    assert_eq!(std::fs::read_to_string(tmp.join("a.bru"))?, MOVABLE);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn agent_mode_enforces_policy_redacts_secrets_and_logs() -> Result<(), Box<dyn std::error::Error>> {
    let (port, server) = serve(vec![(200, r#"{"token":"t-1"}"#)])?;
    let tmp = temp_collection("agent", port)?;
    std::fs::write(
        tmp.join(POLICY_FILE),
        r#"{"environments": {"local": {"allow_hosts": ["127.0.0.1"], "deny_methods": ["GET"]}}}"#,
    )?;
    let mut s = EngineSession::default();
    s.set_agent_dir(tmp.join(".agent"));
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    s.secrets = store_at(&tmp.join(".config-test"));
    s.dispatch_json(
        "env.set_var",
        &json!({"key": "apiKey", "value": "hunter2-secret", "secret": true}),
    )?;
    s.enable_agent_mode();

    // POST is allowed; the secret the agent sees is redacted.
    s.dispatch_json(
        "vars.set",
        &json!({"key": "echo", "value": "hunter2-secret"}),
    )?;
    let vars = s.dispatch_json("vars.list", &json!({}))?;
    assert_eq!(vars["vars"]["echo"], "[secret:apiKey]");
    let run = s.dispatch_json("request.run", &json!({"path": "auth/login.bru"}))?;
    assert_eq!(run["response"]["status"], 200, "{run}");

    // GET is denied by the policy and never reaches the server.
    let me = s.dispatch_json("request.run", &json!({"path": "auth/me.bru"}))?;
    let error = me["error"].as_str().ok_or("no error")?;
    assert!(error.contains("blocked by agent policy"), "{error}");

    // Agents can neither reveal secrets nor answer approvals.
    assert!(
        s.dispatch_json("env.get", &json!({"reveal": true}))
            .is_err()
    );
    assert!(
        s.dispatch_json("agent.approve", &json!({"id": "x"}))
            .is_err()
    );

    let policy = s.dispatch_json("agent.policy", &json!({}))?;
    assert_eq!(policy["agent_mode"], true);
    assert_eq!(policy["policy"]["deny_methods"], json!(["GET"]));

    let activity = s.dispatch_json("agent.activity", &json!({"limit": 3}))?;
    let entries = activity["entries"].as_array().ok_or("entries")?;
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["command"], "agent.policy");
    assert_eq!(entries[1]["command"], "agent.approve");
    assert_eq!(entries[1]["ok"], false);
    assert!(!activity.to_string().contains("hunter2-secret"));

    let seen = server.join().map_err(|_| "server thread")?;
    assert_eq!(seen.len(), 1);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn a_broken_policy_stops_agent_requests() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("badpolicy", 9)?;
    std::fs::write(tmp.join(POLICY_FILE), "{ not json")?;
    let mut s = EngineSession::default();
    s.set_agent_dir(tmp.join(".agent"));
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    s.enable_agent_mode();
    let out = s.dispatch_json("request.run", &json!({"path": "auth/login.bru"}));
    assert!(out.is_err_and(|e| e.to_string().contains("not a valid policy")));
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn imports_openapi_into_the_collection() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("openapi", 9)?;
    let spec = tmp.join("spec.yaml");
    std::fs::write(
        &spec,
        "openapi: 3.0.3\ninfo: {title: Shop}\nservers: [{url: 'https://shop.dev/api'}]\n\
         components:\n  securitySchemes:\n    b: {type: http, scheme: bearer}\n\
         security: [{b: []}]\n\
         paths:\n  /orders/{id}:\n    get:\n      operationId: getOrder\n      tags: [orders]\n\
         \x20     responses: {'200': {description: ok}}\n",
    )?;
    let mut s = EngineSession::default();
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    let out = s.dispatch_json(
        "collection.import_openapi",
        &json!({"file": spec, "folder": "shop", "environment": "shop"}),
    )?;
    assert_eq!(out["written"], json!(["shop/orders/getOrder.bru"]));
    assert_eq!(out["needs_values"], json!(["bearerToken"]));
    let env = std::fs::read_to_string(tmp.join("environments/shop.bru"))?;
    assert!(env.contains("baseUrl: https://shop.dev/api"), "{env}");
    let vars = s.dispatch_json("request.vars", &json!({"path": "shop/orders/getOrder.bru"}))?;
    assert_eq!(vars["variables"][0]["name"], "baseUrl");

    let again = s.dispatch_json(
        "collection.import_openapi",
        &json!({"file": spec, "folder": "shop", "environment": "shop"}),
    )?;
    assert_eq!(again["skipped"], json!(["shop/orders/getOrder.bru"]));
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn snapshots_diffs_and_suggested_assertions() -> Result<(), Box<dyn std::error::Error>> {
    let (port, server) = serve(vec![
        (200, r#"{"token":"t-1","at":"1"}"#),
        (200, r#"{"token":"t-1","at":"2"}"#),
        (200, r#"{"token":"t-2","at":"3","extra":true}"#),
        (200, r#"{"token":"t-3","n":1}"#),
    ])?;
    let tmp = temp_collection("verify", port)?;
    let mut s = EngineSession::default();
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    let login = json!({"path": "auth/login.bru", "ignore": ["res.body.at"]});

    let saved = s.dispatch_json("request.snapshot", &login)?;
    assert_eq!(saved["file"], ".apicraft/snapshots/auth/login.json");
    assert!(tmp.join(".apicraft/snapshots/auth/login.json").exists());
    // The snapshot folder is not part of the collection's tree.
    let info = s.dispatch_json("collection.info", &json!({}))?;
    assert_eq!(info["folders"], json!(["auth"]));

    let same = s.dispatch_json("request.diff", &json!({"path": "auth/login.bru"}))?;
    assert_eq!(same["matches"], true, "{same}");

    let all = s.dispatch_json("collection.diff", &json!({}))?;
    assert_eq!(all["changed"], 1, "{all}");
    assert_eq!(all["missing"], json!(["auth/me.bru"]));
    let changes = &all["entries"][0]["changes"];
    assert_eq!(changes[0]["path"], "res.body.token");
    assert_eq!(changes[1]["path"], "res.body.extra");

    let suggested = s.dispatch_json(
        "request.suggest_assertions",
        &json!({"path": "auth/login.bru", "save": true}),
    )?;
    assert_eq!(suggested["saved"], true);
    let file = std::fs::read_to_string(tmp.join("auth/login.bru"))?;
    assert!(file.contains("res.body.n: isNumber"), "{file}");
    assert_eq!(
        file.matches("res.status:").count(),
        1,
        "kept the existing status check"
    );

    server.join().map_err(|_| "server thread")?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

#[test]
fn queries_are_redacted_but_not_logged() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("query", 9)?;
    let mut s = EngineSession::default();
    s.set_agent_dir(tmp.join(".agent"));
    s.dispatch_json("collection.open", &json!({"path": tmp}))?;
    s.enable_agent_mode();
    s.dispatch_json("vars.set", &json!({"key": "k", "value": "v"}))?;
    s.query_json("collection.list", &json!({}))?;
    let activity = s.dispatch_json("agent.activity", &json!({}))?;
    let commands: Vec<&str> = activity["entries"]
        .as_array()
        .ok_or("entries")?
        .iter()
        .filter_map(|e| e["command"].as_str())
        .collect();
    assert_eq!(commands, vec!["vars.set"]);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}
