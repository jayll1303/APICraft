//! What real `apicraft-cli mcp` and `control` processes write to the agent activity log, and what
//! a person reads there.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server that numbers its answers.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for (n, socket) in listener.incoming().flatten().enumerate() {
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let body = format!(r#"{{"total":{n},"token":"fixture-token-{n}"}}"#);
            let mut socket = reader.into_inner();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nSet-Cookie: sid=fixture-cookie; Path=/\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.shutdown(Shutdown::Write);
            let _ = socket.read_to_end(&mut Vec::new());
        }
    });
    Ok(port)
}

struct Setup {
    dir: PathBuf,
}

impl Setup {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let port = serve()?;
        let dir =
            std::env::temp_dir().join(format!("apicraft_cli_activity_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(
            root.join("apicraft.policy.json"),
            r#"{"default": {"approve_methods": ["POST"], "deny_methods": ["DELETE"]}}"#,
        )?;
        for method in ["get", "post", "delete"] {
            std::fs::write(
                root.join(format!("{method}.bru")),
                format!("{method} {{\n  url: http://127.0.0.1:{port}/x\n}}\n"),
            )?;
        }
        Ok(Self { dir })
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"));
        cli.args(args)
            .envs([("APICRAFT_CONFIG_DIR", self.dir.join("config"))])
            .env("APICRAFT_SECRET_STORE", "file")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        cli
    }

    fn agent(&self, command: &str, more: &[&str]) -> Result<Agent, Box<dyn std::error::Error>> {
        let root = self.dir.join("collection");
        let mut cli = self.cli(&[command, "--collection"]);
        let mut child = cli.arg(root).args(more).spawn()?;
        let answers = BufReader::new(child.stdout.take().ok_or("stdout")?);
        Ok(Agent { child, answers })
    }

    fn person(&self, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = self.cli(args).stdin(Stdio::null()).output()?;
        if !out.status.success() {
            return Err(format!("{args:?} failed").into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// An agent's connection to a running process.
struct Agent {
    child: Child,
    answers: BufReader<std::process::ChildStdout>,
}

impl Agent {
    fn send(&mut self, message: &Value) -> TestResult {
        writeln!(self.child.stdin.as_mut().ok_or("stdin")?, "{message}")?;
        Ok(())
    }

    fn answer(&mut self) -> Result<Value, Box<dyn std::error::Error>> {
        let mut line = String::new();
        self.answers.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }

    fn ask(&mut self, message: &Value) -> Result<Value, Box<dyn std::error::Error>> {
        self.send(message)?;
        self.answer()
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn call(tool: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool}})
}

#[test]
fn a_person_sees_what_agents_did() -> TestResult {
    let s = Setup::new()?;
    let mut mcp = s.agent("mcp", &[])?;
    mcp.ask(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"clientInfo": {"name": "test-agent", "version": "2.1"}}}))?;
    mcp.ask(&call("call_get"))?;
    let blocked = mcp.ask(&call("call_delete"))?;
    assert_eq!(blocked["result"]["isError"], true);

    mcp.send(&call("call_post"))?;
    let mut approval = Value::Null;
    for _ in 0..200 {
        let waiting: Value = serde_json::from_str(&s.person(&["exec", "agent.approvals"])?)?;
        approval = waiting["approvals"][0].clone();
        if approval.is_object() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(approval["agent"], "test-agent 2.1", "{approval}");
    s.person(&[
        "exec",
        "agent.approve",
        &json!({"id": approval["id"]}).to_string(),
    ])?;
    assert_eq!(mcp.answer()?["result"]["isError"], false);

    // Another agent, over the other channel, sends the first request again.
    let mut control = s.agent("control", &["--agent", "--agent-name", "nightly"])?;
    let again = json!({"id": 1, "command": "request.run", "args": {"path": "get.bru"}});
    assert_eq!(control.ask(&again)?["ok"], true);

    let text = s.person(&["activity"])?;
    for wanted in [
        "test-agent 2.1  request.run",
        "nightly  request.run",
        "blocked: DELETE is not allowed for agents",
        "200 · approved by a person",
    ] {
        assert!(text.contains(wanted), "no '{wanted}' in {text}");
    }

    let log: Value = serde_json::from_str(&s.person(&["activity", "--json", "--limit", "1"])?)?;
    let id = log["entries"][0]["requests"][0]["id"]
        .as_str()
        .ok_or("id")?
        .to_string();
    let compared = s.person(&["activity", "compare", &id])?;
    assert!(
        compared.contains("by test-agent 2.1") && compared.contains("res.body.total  0 → 2"),
        "{compared}"
    );
    assert!(compared.contains("1 values are hidden"), "{compared}");

    for folder in ["config/agent", "config/agent/responses"] {
        for file in std::fs::read_dir(s.dir.join(folder))? {
            let path = file?.path();
            if path.is_file() {
                let text = std::fs::read_to_string(&path)?;
                assert!(!text.contains("fixture"), "{}: {text}", path.display());
            }
        }
    }
    Ok(())
}
