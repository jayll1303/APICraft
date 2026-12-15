use std::io::{BufRead, Write};
use std::path::PathBuf;

use apicraft_engine::{COMMAND_CATALOG, CommandOutput, EngineCommand, EngineSession};

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

fn extract_json_string(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = raw.find(&needle)?;
    let after = &raw[idx + needle.len()..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    other => out.push(other),
                }
            }
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_json_id(raw: &str) -> String {
    let Some(idx) = raw.find("\"id\"") else {
        return String::from("null");
    };
    let after = &raw[idx + 4..];
    let Some(colon) = after.find(':') else {
        return String::from("null");
    };
    let rest = after[colon + 1..].trim_start();
    if rest.starts_with('"')
        && let Some(s) = extract_json_string(raw, "id")
    {
        return format!("\"{}\"", json_escape(&s));
    }
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if token.is_empty() {
        String::from("null")
    } else {
        token
    }
}

/// Handles a single JSON-RPC 2.0 MCP line and returns the serialized JSON response.
#[must_use]
pub fn handle_mcp_line(session: &mut EngineSession, line: &str) -> String {
    let id = extract_json_id(line);
    let method = extract_json_string(line, "method").unwrap_or_default();

    match method.as_str() {
        "initialize" => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"apicraft-mcp\",\"version\":\"0.1.0\"}}}}}}"
        ),
        "tools/list" => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"apicraft_commands\",\"description\":\"List all registered APICraft engine commands\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{}}}}}},{{\"name\":\"apicraft_open_collection\",\"description\":\"Open a local Bruno-compatible collection directory\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"path\":{{\"type\":\"string\"}}}},\"required\":[\"path\"]}}}},{{\"name\":\"apicraft_list_requests\",\"description\":\"List requests in the active collection\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{}}}}}},{{\"name\":\"apicraft_run_request\",\"description\":\"Execute a request by relative path in the active collection\",\"inputSchema\":{{\"type\":\"object\",\"properties\":{{\"relative_path\":{{\"type\":\"string\"}}}},\"required\":[\"relative_path\"]}}}}]}}}}",
        ),
        "tools/call" => {
            let tool = extract_json_string(line, "name").unwrap_or_default();
            let text_result = match tool.as_str() {
                "apicraft_commands" => {
                    let lines: Vec<String> = COMMAND_CATALOG
                        .iter()
                        .map(|c| format!("{}: {}", c.id, c.description))
                        .collect();
                    Ok(lines.join("\n"))
                }
                "apicraft_open_collection" => {
                    if let Some(path) = extract_json_string(line, "path") {
                        session
                            .dispatch(EngineCommand::OpenCollection {
                                path: PathBuf::from(path),
                            })
                            .map(|out| format!("{out:?}"))
                            .map_err(|e| e.to_string())
                    } else {
                        Err(String::from("missing required argument 'path'"))
                    }
                }
                "apicraft_list_requests" => session
                    .dispatch(EngineCommand::ListRequests)
                    .map(|out| match out {
                        CommandOutput::RequestList(items) => items
                            .into_iter()
                            .map(|(p, m, n)| format!("{m} {} ({n})", p.display()))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        other => format!("{other:?}"),
                    })
                    .map_err(|e| e.to_string()),
                "apicraft_run_request" => {
                    if let Some(rel) = extract_json_string(line, "relative_path") {
                        session
                            .dispatch(EngineCommand::RunRequest {
                                relative_path: PathBuf::from(rel),
                            })
                            .map(|out| match out {
                                CommandOutput::Response(r) => format!(
                                    "HTTP {} {} ({} ms)\n{}",
                                    r.status, r.reason, r.duration_ms, r.body
                                ),
                                other => format!("{other:?}"),
                            })
                            .map_err(|e| e.to_string())
                    } else {
                        Err(String::from("missing required argument 'relative_path'"))
                    }
                }
                _ => Err(format!("unknown tool '{tool}'")),
            };

            match text_result {
                Ok(text) => format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}}}",
                    json_escape(&text)
                ),
                Err(err) => format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"isError\":true,\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}}}",
                    json_escape(&err)
                ),
            }
        }
        _ => format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32601,\"message\":\"Method not found: {}\"}}}}",
            json_escape(&method)
        ),
    }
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
        let response = handle_mcp_line(session, &line);
        writeln!(writer, "{response}")?;
        writer.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_initialize_and_tools_list() {
        let mut session = EngineSession::default();
        let init = handle_mcp_line(
            &mut session,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
        );
        assert!(init.contains("\"apicraft-mcp\""));

        let list = handle_mcp_line(
            &mut session,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        );
        assert!(list.contains("apicraft_run_request"));

        let cmds = handle_mcp_line(
            &mut session,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"apicraft_commands","arguments":{}}}"#,
        );
        assert!(cmds.contains("collection.open"));
    }
}
