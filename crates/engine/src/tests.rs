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
    s.secrets = store_at(&config, &tmp);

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

fn store_at(config: &Path, root: &Path) -> SecretStore {
    SecretStore::at(config.join("secrets.json"), root)
}

#[test]
fn network_errors_are_reports_not_failures() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp_collection("neterr", 1)?;
    let mut s = EngineSession::default();
    s.dispatch(EngineCommand::OpenCollection { path: tmp.clone() })?;
    let out = s.dispatch(EngineCommand::RunRequest {
        relative_path: PathBuf::from("auth/login.bru"),
        draft: None,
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
