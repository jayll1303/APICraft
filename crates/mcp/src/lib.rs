//! A Model Context Protocol server over stdio (JSON-RPC 2.0, one message per line).
//!
//! - Every engine command is a tool, named by its id with dots as underscores (`request.run` →
//!   `request_run`).
//! - Every request of the open collection is a tool too, `call_<path>` (`users/list.bru` →
//!   `call_users_list`), whose inputs are the `{{variables}}` it reads: the agent calls the API
//!   as typed tools without writing code. It runs as `request.run` with those variables.
//! - Every request is a resource (`apicraft://request/<path>`), with the collection overview at
//!   `apicraft://collection`.
//! - Commands that change the collection send `notifications/tools/list_changed` and
//!   `notifications/resources/list_changed`.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use apicraft_engine::{COMMAND_CATALOG, CommandSpec, EngineSession};
use serde_json::{Map, Value, json};

const PROTOCOL_VERSION: &str = "2025-06-18";
/// The prefix of a request's tool name.
const CALL_PREFIX: &str = "call_";
const REQUEST_URI: &str = "apicraft://request/";
const COLLECTION_URI: &str = "apicraft://collection";
/// MCP clients accept tool names up to this length.
const MAX_TOOL_NAME: usize = 64;
/// Commands after which the request tools and resources may differ.
const CHANGES_TOOLS: &[&str] = &[
    "collection.open",
    "collection.create",
    "collection.reload",
    "collection.import",
    "collection.import_openapi",
    "folder.create",
    "request.create",
    "request.save",
    "request.rename",
    "request.move",
    "request.duplicate",
    "request.delete",
    "env.select",
];

fn input_schema(spec: &CommandSpec) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for p in spec.params {
        let mut schema = json!({"type": p.kind, "description": p.description});
        if p.kind == "array" {
            schema["items"] = json!({"type": "string"});
        }
        props.insert(p.name.to_string(), schema);
        if p.required {
            required.push(Value::from(p.name));
        }
    }
    json!({"type": "object", "properties": props, "required": required})
}

/// A request's tool name: `call_` and its path, letters, digits and `_` only.
fn request_tool_name(path: &str) -> String {
    let stem = path.strip_suffix(".bru").unwrap_or(path);
    let mut name = String::from(CALL_PREFIX);
    let mut last_sep = true;
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c.to_ascii_lowercase());
            last_sep = false;
        } else if !last_sep {
            name.push('_');
            last_sep = true;
        }
    }
    let trimmed = name.trim_end_matches('_');
    trimmed.chars().take(MAX_TOOL_NAME).collect()
}

/// One tool per request of the open collection: `(tool name, request path, tool)`.
fn request_tools(session: &mut EngineSession) -> Vec<(String, String, Value)> {
    let Ok(list) = session.query_json("collection.list", &Value::Null) else {
        return Vec::new();
    };
    let secrets = session.redactor();
    let mut taken: BTreeSet<String> = COMMAND_CATALOG.iter().map(CommandSpec::tool_name).collect();
    let mut out = Vec::new();
    for item in list["requests"].as_array().into_iter().flatten() {
        let Some(path) = item["path"].as_str() else {
            continue;
        };
        let base = request_tool_name(path);
        let mut name = base.clone();
        let mut n = 2;
        while taken.contains(&name) {
            let suffix = format!("_{n}");
            let keep = MAX_TOOL_NAME.saturating_sub(suffix.len());
            name = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
            n += 1;
        }
        taken.insert(name.clone());

        let mut props = Map::new();
        if let Ok(vars) = session.query_json("request.vars", &json!({"path": path})) {
            for v in vars["variables"].as_array().into_iter().flatten() {
                let Some(var) = v["name"].as_str() else {
                    continue;
                };
                let now = match v["value"].as_str() {
                    Some(value) => format!(" (now: {})", secrets.clean(value)),
                    None => String::from(" (no value yet)"),
                };
                props.insert(
                    var.to_string(),
                    json!({"type": "string", "description": format!("Value for {{{{{var}}}}}{now}")}),
                );
            }
        }
        props.insert(
            String::from("body"),
            json!({"type": "string", "description": "Replaces the request body for this call (JSON or text)"}),
        );
        let mut description = format!(
            "{} {} — {} ({path}). Runs the saved request with the active environment, its \
             scripts and checks; inputs override its {{{{variables}}}} for this call only.",
            item["method"].as_str().unwrap_or(""),
            item["url"].as_str().unwrap_or(""),
            item["name"].as_str().unwrap_or(""),
        );
        if let Ok(details) = session.query_json("request.get", &json!({"path": path}))
            && let Some(docs) = details["request"]["docs"].as_str()
            && !docs.trim().is_empty()
        {
            description.push_str("\n\n");
            description.extend(docs.trim().chars().take(600));
        }
        let tool = json!({
            "name": name,
            "title": item["name"],
            "description": description,
            "inputSchema": {"type": "object", "properties": props},
        });
        out.push((name, path.to_string(), tool));
    }
    out
}

fn tools(session: &mut EngineSession) -> Value {
    let mut list: Vec<Value> = COMMAND_CATALOG
        .iter()
        .map(|spec| {
            json!({
                "name": spec.tool_name(),
                "title": spec.id,
                "description": spec.description,
                "inputSchema": input_schema(spec),
            })
        })
        .collect();
    list.extend(request_tools(session).into_iter().map(|(_, _, tool)| tool));
    json!({ "tools": list })
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

/// `request` (as `request.get` returns it) with `text` as its body: text and XML bodies keep
/// their kind, anything else becomes JSON.
fn with_body(mut request: Value, text: String) -> Value {
    let mode = match request["body"]["mode"].as_str() {
        Some(m @ ("text" | "xml")) => m.to_string(),
        _ => String::from("json"),
    };
    request["body"] = json!({"mode": mode, "content": text});
    request
}

/// Runs a request's tool: its inputs become variables of this run, and `body` replaces the
/// body of a draft.
fn call_request(session: &mut EngineSession, path: &str, args: &Value) -> Value {
    let mut vars = args.as_object().cloned().unwrap_or_default();
    let body = vars.remove("body");
    let mut run_args = json!({"path": path, "vars": vars});
    if let Some(Value::String(text)) = body {
        let draft = match session.query_json("request.get", &json!({"path": path})) {
            Ok(details) => details["request"].clone(),
            Err(e) => return tool_result(e.to_string(), true),
        };
        run_args["request"] = with_body(draft, text);
    }
    match session.dispatch_json("request.run", &run_args) {
        Ok(out) => {
            let failed = out["error"].is_string();
            tool_result(pretty(&out), failed)
        }
        Err(e) => tool_result(e.to_string(), true),
    }
}

fn call_tool(session: &mut EngineSession, params: &Value) -> (Value, bool) {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    if let Some(spec) = COMMAND_CATALOG
        .iter()
        .find(|s| s.tool_name() == name || s.id == name)
    {
        let result = match session.dispatch_json(spec.id, &args) {
            Ok(out) => tool_result(pretty(&out), false),
            Err(e) => tool_result(e.to_string(), true),
        };
        let changed = CHANGES_TOOLS.contains(&spec.id) && result["isError"] == false;
        return (result, changed);
    }
    if name.starts_with(CALL_PREFIX)
        && let Some((_, path, _)) = request_tools(session)
            .into_iter()
            .find(|(n, _, _)| n == name)
    {
        return (call_request(session, &path, &args), false);
    }
    (tool_result(format!("unknown tool '{name}'"), true), false)
}

fn resources(session: &mut EngineSession) -> Value {
    let mut list = Vec::new();
    if let Ok(info) = session.query_json("collection.info", &Value::Null) {
        list.push(json!({
            "uri": COLLECTION_URI,
            "name": "collection",
            "title": info["name"],
            "description": "The open collection: folders, environments and every request",
            "mimeType": "application/json",
        }));
    }
    if let Ok(requests) = session.query_json("collection.list", &Value::Null) {
        for r in requests["requests"].as_array().into_iter().flatten() {
            let Some(path) = r["path"].as_str() else {
                continue;
            };
            list.push(json!({
                "uri": format!("{REQUEST_URI}{path}"),
                "name": path,
                "title": r["name"],
                "description": format!("{} {}", r["method"].as_str().unwrap_or(""), r["url"].as_str().unwrap_or("")),
                "mimeType": "application/json",
            }));
        }
    }
    json!({ "resources": list })
}

fn read_resource(session: &mut EngineSession, params: &Value) -> Result<Value, String> {
    let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
    let value = if uri == COLLECTION_URI {
        let info = session
            .query_json("collection.info", &Value::Null)
            .map_err(|e| e.to_string())?;
        let list = session
            .query_json("collection.list", &Value::Null)
            .map_err(|e| e.to_string())?;
        json!({"collection": info, "requests": list["requests"]})
    } else if let Some(path) = uri.strip_prefix(REQUEST_URI) {
        let mut details = session
            .query_json("request.get", &json!({"path": path}))
            .map_err(|e| e.to_string())?;
        if let Ok(vars) = session.query_json("request.vars", &json!({"path": path})) {
            details["variables"] = vars["variables"].clone();
        }
        details
    } else {
        return Err(format!("unknown resource '{uri}'"));
    };
    Ok(json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": pretty(&value)}]}))
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Names the agent in the activity log as its client introduces itself, unless a person gave it a
/// name when starting the server.
fn name_agent(session: &mut EngineSession, params: &Value) {
    let client = |key: &str| {
        params
            .pointer(&format!("/clientInfo/{key}"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    if session.agent_name().is_none() {
        session.set_agent_name(&format!("{} {}", client("name"), client("version")));
    }
}

/// Handles one JSON-RPC message: the response (none for a notification), then any
/// notifications to send after it.
#[must_use]
pub fn handle(session: &mut EngineSession, line: &str) -> Vec<Value> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return vec![error(&Value::Null, -32700, &format!("parse error: {e}"))],
    };
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notifications (no id) get no answer.
    let Some(id) = msg.get("id").cloned() else {
        return Vec::new();
    };
    let mut changed = false;
    if method == "initialize" {
        name_agent(session, &params);
    }
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": {
                "tools": {"listChanged": true},
                "resources": {"listChanged": true},
            },
            "serverInfo": {"name": "apicraft", "title": "APICraft", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Drive APICraft, a local .bru API client. Open a collection with \
                collection_open (or collection_import into a new one), then call its \
                requests as call_* tools. Verify changes with request_snapshot and request_diff. \
                Requests follow the collection's apicraft.policy.json; some may wait for a \
                person's approval. Secret values are shown as [secret:name].",
        }),
        "ping" => json!({}),
        "tools/list" => tools(session),
        "tools/call" => {
            let (result, did_change) = call_tool(session, &params);
            changed = did_change;
            result
        }
        "resources/list" => resources(session),
        "resources/read" => match read_resource(session, &params) {
            Ok(v) => v,
            Err(e) => return vec![error(&id, -32002, &e)],
        },
        other => return vec![error(&id, -32601, &format!("method not found: {other}"))],
    };
    let mut out = vec![json!({"jsonrpc": "2.0", "id": id, "result": result})];
    if changed {
        for method in [
            "notifications/tools/list_changed",
            "notifications/resources/list_changed",
        ] {
            out.push(json!({"jsonrpc": "2.0", "method": method}));
        }
    }
    out
}

/// Handles one JSON-RPC message. Returns the response, or `None` for a notification.
#[must_use]
pub fn handle_message(session: &mut EngineSession, line: &str) -> Option<Value> {
    handle(session, line).into_iter().next()
}

/// Handles one JSON-RPC line and returns the serialized messages, one per line (empty for a
/// notification).
#[must_use]
pub fn handle_mcp_line(session: &mut EngineSession, line: &str) -> String {
    handle(session, line)
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs the stdio JSON-RPC 2.0 MCP server loop until EOF.
pub fn serve_stdio<R: BufRead, W: Write>(
    session: &mut EngineSession,
    reader: R,
    mut writer: W,
) -> std::io::Result<()> {
    for line_res in reader.lines() {
        let line = line_res?;
        if line.trim().is_empty() {
            continue;
        }
        for message in handle(session, &line) {
            writeln!(writer, "{message}")?;
        }
        writer.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_every_command_as_a_tool_and_calls_one() -> Result<(), Box<dyn std::error::Error>> {
        let mut session = EngineSession::default();
        let init = handle_message(
            &mut session,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        )
        .ok_or("no init response")?;
        assert_eq!(init["result"]["serverInfo"]["name"], "apicraft");
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");

        assert!(
            handle_message(
                &mut session,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            )
            .is_none()
        );

        let list = handle_message(
            &mut session,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .ok_or("no list")?;
        let tools = list["result"]["tools"].as_array().ok_or("tools")?;
        assert_eq!(tools.len(), COMMAND_CATALOG.len());
        assert!(tools.iter().any(|t| t["name"] == "request_run"));

        let call = handle_message(
            &mut session,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"app_commands","arguments":{}}}"#,
        )
        .ok_or("no call")?;
        assert_eq!(call["result"]["isError"], false);
        let text = call["result"]["content"][0]["text"]
            .as_str()
            .ok_or("text")?;
        assert!(text.contains("collection.open"));

        let bad = handle_message(
            &mut session,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"collection_list"}}"#,
        )
        .ok_or("no bad")?;
        assert_eq!(bad["result"]["isError"], true);
        Ok(())
    }

    #[test]
    fn moves_a_request_through_the_tool_call() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = std::env::temp_dir().join(format!("apicraft_mcp_move_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("sub"))?;
        std::fs::write(tmp.join("bruno.json"), r#"{"name": "Mcp Move"}"#)?;
        std::fs::write(
            tmp.join("a.bru"),
            "meta {\n  name: A\n  type: http\n  seq: 1\n}\n\nget {\n  url: http://127.0.0.1:9/a\n}\n",
        )?;

        let mut session = EngineSession::default();
        let list = handle_message(
            &mut session,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        )
        .ok_or("no list")?;
        let tools = list["result"]["tools"].as_array().ok_or("tools")?;
        let tool = tools
            .iter()
            .find(|t| t["name"] == "request_move")
            .ok_or("request_move is not listed")?;
        let required = tool["inputSchema"]["required"]
            .as_array()
            .ok_or("required")?;
        assert!(required.iter().any(|r| r == "path"));
        assert!(required.iter().any(|r| r == "folder"));

        let call = |session: &mut EngineSession, id: u32, name: &str, args: Value| {
            let msg = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": name, "arguments": args}});
            handle_message(session, &msg.to_string())
        };
        let open =
            call(&mut session, 2, "collection_open", json!({"path": tmp})).ok_or("no open")?;
        assert_eq!(open["result"]["isError"], false);
        let moved = call(
            &mut session,
            3,
            "request_move",
            json!({"path": "a.bru", "folder": "sub"}),
        )
        .ok_or("no move")?;
        assert_eq!(moved["result"]["isError"], false, "{moved}");
        assert!(tmp.join("sub/a.bru").exists());
        assert!(!tmp.join("a.bru").exists());
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn requests_are_tools_and_resources() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let server = std::thread::spawn(move || -> Option<String> {
            let (mut socket, _) = listener.accept().ok()?;
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).ok()?;
            let body = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(resp.as_bytes()).ok()?;
            Some(String::from_utf8_lossy(&buf[..n]).into_owned())
        });

        let tmp = std::env::temp_dir().join(format!("apicraft_mcp_tools_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("users"))?;
        std::fs::write(tmp.join("bruno.json"), r#"{"name": "Tools"}"#)?;
        std::fs::write(
            tmp.join("users/get user.bru"),
            format!(
                "meta {{\n  name: Get user\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/users/{{{{id}}}}\n}}\n\ndocs {{\n  Reads one user.\n}}\n"
            ),
        )?;

        let mut session = EngineSession::default();
        let send = |session: &mut EngineSession, id: u32, method: &str, params: Value| {
            handle(
                session,
                &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
                    .to_string(),
            )
        };
        let opened = send(
            &mut session,
            1,
            "tools/call",
            json!({"name": "collection_open", "arguments": {"path": tmp}}),
        );
        assert_eq!(
            opened.len(),
            3,
            "response plus two list_changed notifications"
        );
        assert_eq!(opened[1]["method"], "notifications/tools/list_changed");

        let list = send(&mut session, 2, "tools/list", json!({}));
        let tools = list[0]["result"]["tools"].as_array().ok_or("tools")?;
        let tool = tools
            .iter()
            .find(|t| t["name"] == "call_users_get_user")
            .ok_or("no request tool")?;
        assert!(tool["inputSchema"]["properties"]["id"].is_object());
        assert!(
            tool["description"]
                .as_str()
                .is_some_and(|d| d.contains("Reads one user"))
        );

        let call = send(
            &mut session,
            3,
            "tools/call",
            json!({"name": "call_users_get_user", "arguments": {"id": "42"}}),
        );
        assert_eq!(call[0]["result"]["isError"], false, "{}", call[0]);
        let seen = server.join().map_err(|_| "server")?.ok_or("no request")?;
        assert!(seen.starts_with("GET /users/42 "), "{seen}");
        // The input lived for that call only.
        let vars = send(&mut session, 4, "tools/call", json!({"name": "vars_list"}));
        assert!(
            !vars[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("42")
        );

        let res = send(&mut session, 5, "resources/list", json!({}));
        let uris: Vec<&str> = res[0]["result"]["resources"]
            .as_array()
            .ok_or("resources")?
            .iter()
            .filter_map(|r| r["uri"].as_str())
            .collect();
        assert_eq!(
            uris,
            vec![COLLECTION_URI, "apicraft://request/users/get user.bru"]
        );
        let read = send(
            &mut session,
            6,
            "resources/read",
            json!({"uri": "apicraft://request/users/get user.bru"}),
        );
        let text = read[0]["result"]["contents"][0]["text"]
            .as_str()
            .ok_or("text")?;
        assert!(text.contains("\"variables\""));
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn body_input_replaces_the_body() {
        let text = |mode: &str| {
            let r = with_body(
                json!({"body": {"mode": mode, "content": "old"}}),
                String::from("new"),
            );
            (r["body"]["mode"].clone(), r["body"]["content"].clone())
        };
        assert_eq!(text("xml"), (json!("xml"), json!("new")));
        assert_eq!(text("none"), (json!("json"), json!("new")));
    }

    #[test]
    fn tool_names_are_clean_and_short() {
        assert_eq!(
            request_tool_name("users/Get User (2).bru"),
            "call_users_get_user_2"
        );
        assert!(request_tool_name(&"a".repeat(100)).len() <= MAX_TOOL_NAME);
    }
}
