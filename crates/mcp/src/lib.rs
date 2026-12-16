//! A Model Context Protocol server over stdio (JSON-RPC 2.0, one message per line). Every engine
//! command is a tool, named by its id with dots as underscores (`request.run` → `request_run`).

use std::io::{BufRead, Write};

use apicraft_engine::{COMMAND_CATALOG, CommandSpec, EngineSession};
use serde_json::{Map, Value, json};

const PROTOCOL_VERSION: &str = "2025-06-18";

fn input_schema(spec: &CommandSpec) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for p in spec.params {
        props.insert(
            p.name.to_string(),
            json!({"type": p.kind, "description": p.description}),
        );
        if p.required {
            required.push(Value::from(p.name));
        }
    }
    json!({"type": "object", "properties": props, "required": required})
}

fn tools() -> Value {
    let list: Vec<Value> = COMMAND_CATALOG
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
    json!({ "tools": list })
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn call_tool(session: &mut EngineSession, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let Some(spec) = COMMAND_CATALOG
        .iter()
        .find(|s| s.tool_name() == name || s.id == name)
    else {
        return tool_result(format!("unknown tool '{name}'"), true);
    };
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    match session.dispatch_json(spec.id, &args) {
        Ok(out) => tool_result(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
            false,
        ),
        Err(e) => tool_result(e.to_string(), true),
    }
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Handles one JSON-RPC message. Returns the response, or `None` for a notification.
#[must_use]
pub fn handle_message(session: &mut EngineSession, line: &str) -> Option<Value> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(error(&Value::Null, -32700, &format!("parse error: {e}"))),
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notifications (no id) get no answer.
    let id = id?;
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "apicraft", "title": "APICraft", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Drive APICraft, a local .bru API client. Start with collection_open, then collection_list, request_run and collection_run.",
        }),
        "ping" => json!({}),
        "tools/list" => tools(),
        "tools/call" => call_tool(session, &params),
        other => return Some(error(&id, -32601, &format!("method not found: {other}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Handles one JSON-RPC line and returns the serialized response (empty for a notification).
#[must_use]
pub fn handle_mcp_line(session: &mut EngineSession, line: &str) -> String {
    handle_message(session, line).map_or_else(String::new, |v| v.to_string())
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
        if let Some(response) = handle_message(session, &line) {
            writeln!(writer, "{response}")?;
            writer.flush()?;
        }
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
}
