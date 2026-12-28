//! Server-sent events and WebSockets through a real `apicraft-cli` process.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LONG: Duration = Duration::from_secs(30);

struct Setup {
    dir: PathBuf,
}

impl Setup {
    fn new(tag: &str, port: u16) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("apicraft_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"CLI"}"#)?;
        std::fs::write(
            dir.join("collection/events.bru"),
            format!(
                "meta {{\n  name: events\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/\n  auth: none\n}}\n"
            ),
        )?;
        Ok(Self { dir })
    }

    fn run(&self, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"));
        cli.arg("run")
            .arg(self.dir.join("collection"))
            .arg("events.bru")
            .args(args)
            .envs([
                ("APICRAFT_CONFIG_DIR", self.dir.join("config")),
                // Never the keychain of whoever runs the tests.
                ("APICRAFT_SECRET_STORE", PathBuf::from("file")),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cli
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn events_are_printed_while_the_stream_goes_on_and_the_command_ends() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (go, wait) = channel::<()>();
    std::thread::spawn(move || {
        for (i, mut socket) in listener.incoming().flatten().enumerate() {
            let _ = socket.read(&mut [0; 4096]);
            let _ = socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: one\n\n",
            );
            if i == 0 {
                let _ = wait.recv_timeout(LONG);
            }
            let _ = socket.write_all(b"event: add\nid: 2\ndata: two\n\n");
            // It never ends the stream itself.
            let _ = socket.read(&mut [0; 1]);
        }
    });
    let s = Setup::new("streams", port)?;
    let mut child = s.run(&["--max-events", "2"]).spawn()?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("no output")?).lines();
    let first = lines.next().ok_or("no line")??;
    assert_eq!(first, "→ 200 OK · HTTP/1.1 · listening");
    let event = lines.next().ok_or("no event")??;
    assert!(event.ends_with("] message: one"), "{event}");
    // Only now does the server send the next one.
    go.send(())?;
    let rest = lines.collect::<Result<Vec<_>, _>>()?.join("\n");
    assert!(rest.contains("] add #2: two"), "{rest}");
    assert!(rest.contains("2 events · stopped at the event limit"));
    assert!(child.wait()?.success());

    // A stream nobody ends stops in time, and JSON output is one document.
    let started = Instant::now();
    let out = s.run(&["--json", "--max-time", "1"]).output()?;
    assert!(started.elapsed() < LONG);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["response"]["stream"]["end"], "time_limit");
    assert_eq!(json["response"]["stream"]["count"], 2);

    for bad in [["--max-time", "0"], ["--max-events", "10001"]] {
        assert!(!s.run(&bad).output()?.status.success());
    }
    Ok(())
}

#[test]
fn a_websocket_sends_prints_and_ends() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let Ok(mut socket) = tungstenite::accept(socket) else {
                continue;
            };
            // Sends back what it gets, and never closes.
            while let Ok(message) = socket.read() {
                if message.is_text() {
                    let _ = socket.send(message);
                }
            }
        }
    });
    let s = Setup::new("websocket", port)?;
    std::fs::write(
        s.dir.join("collection/events.bru"),
        format!(
            "meta {{\n  name: live\n  type: ws\n}}\n\nws {{\n  url: ws://127.0.0.1:{port}/\n  body: ws\n}}\n\nbody:ws {{\n  content: '''\n    hello {{{{who}}}}\n  '''\n}}\n"
        ),
    )?;
    let started = Instant::now();
    let out = s.run(&["--var", "who=you", "--max-time", "2"]).output()?;
    assert!(started.elapsed() < LONG);
    let text = String::from_utf8(out.stdout)?;
    assert!(out.status.success(), "{text}");
    for part in [
        "→ 101 Switching Protocols · HTTP/1.1 · listening",
        "] sent: hello you",
        "] received: hello you",
        "1 messages · stopped at the time limit",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let out = s
        .run(&["--var", "who=you", "--json", "--max-events", "1"])
        .output()?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["response"]["stream"]["end"], "count_limit");
    assert_eq!(json["response"]["body"], "[\n\"hello you\"\n]");
    Ok(())
}
