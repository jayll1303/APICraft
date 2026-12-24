//! `apicraft-cli check` as CI runs it: exit status, log and report, none of which holds a secret.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server that echoes the `X-Key` header, and answers in another way once `changed` is set.
fn serve(changed: Arc<AtomicBool>) -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let mut reader = BufReader::new(socket);
            let mut key = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("x-key")
                {
                    key = value.trim().to_string();
                }
            }
            let body = if changed.load(Ordering::Relaxed) {
                format!(
                    r#"{{"key":"{key}","total":2,"token":"fixture-new-token","fixture0key0as0name1":1}}"#
                )
            } else {
                format!(r#"{{"key":"{key}","total":1,"token":"fixture-token"}}"#)
            };
            let _ = write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(port)
}

struct Setup {
    dir: PathBuf,
    changed: Arc<AtomicBool>,
}

impl Setup {
    fn new(tag: &str, checks: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let changed = Arc::new(AtomicBool::new(false));
        let port = serve(Arc::clone(&changed))?;
        let dir = std::env::temp_dir().join(format!("apicraft_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"Shop"}"#)?;
        std::fs::write(
            dir.join("collection/orders.bru"),
            format!(
                "meta {{\n  name: Orders\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/orders\n}}\n\nheaders {{\n  X-Key: {{{{key}}}}\n}}\n{checks}"
            ),
        )?;
        let s = Self { dir, changed };
        let saved = s
            .cli("exec", &[])
            .args([
                "request.snapshot",
                r#"{"path":"orders.bru"}"#,
                "--collection",
            ])
            .arg(s.dir.join("collection"))
            .output()?;
        assert!(saved.status.success(), "{saved:?}");
        Ok(s)
    }

    fn cli(&self, command: &str, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"));
        cli.arg(command).args(args).envs([
            ("APICRAFT_CONFIG_DIR", self.dir.join("config")),
            ("APICRAFT_SECRETS", PathBuf::from("key=fixture-secret\n\n")),
            ("APICRAFT_SECRET_STORE", PathBuf::from("file")),
        ]);
        cli
    }

    /// Runs `check` and returns its exit code and everything it wrote.
    fn check(&self, more: &[&str]) -> Result<(Option<i32>, String), Box<dyn std::error::Error>> {
        let report = self.dir.join("report.md");
        let out: Output = self
            .cli("check", &[])
            .arg(self.dir.join("collection"))
            .arg("--report")
            .arg(&report)
            .args(more)
            .output()?;
        let text = format!(
            "{}{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            std::fs::read_to_string(report)?
        );
        assert!(!text.contains("fixture"), "{text}");
        Ok((out.status.code(), text))
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_changed_response_is_reported_without_values() -> TestResult {
    let s = Setup::new(
        "check_changed",
        "\nassert {\n  res.body.key: eq {{key}}\n}\n",
    )?;
    let (code, text) = s.check(&[])?;
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("### ✅ API check: `Shop`"), "{text}");

    s.changed.store(true, Ordering::Relaxed);
    let (code, text) = s.check(&[])?;
    assert_eq!(code, Some(0), "a change alone does not fail: {text}");
    for wanted in [
        "1 passed, 0 failed, 1 changed, 0 without a snapshot",
        "| `orders.bru` | `res.body.total` | changed |",
        "| `orders.bru` | `res.body.token` | changed |",
        "| `orders.bru` | `res.body.…` | added |",
        "    snapshot: res.body.total changed",
    ] {
        assert!(text.contains(wanted), "no '{wanted}' in {text}");
    }
    assert_eq!(s.check(&["--fail-on-changes"])?.0, Some(1));
    Ok(())
}

#[test]
fn failed_checks_fail_the_run_and_show_no_value() -> TestResult {
    let s = Setup::new(
        "check_failed",
        "\nassert {\n  res.body.token: eq {{key}}\n  res.status: eq 200\n}\n\ntests {\n  test(\"no key\", || expect(res.body.key == \"\"));\n  test(\"is \" + res.body.key, || expect(false));\n}\n",
    )?;
    let (code, text) = s.check(&[])?;
    assert_eq!(code, Some(1), "{text}");
    for wanted in [
        "0 passed, 1 failed",
        "| `orders.bru` | `assertion res.body.token: eq {{key}}` |",
        "| `orders.bru` | `test \"no key\"` |",
        "| `orders.bru` | `a test` |",
    ] {
        assert!(text.contains(wanted), "no '{wanted}' in {text}");
    }
    assert!(!text.contains("res.status: eq 200"), "{text}");
    Ok(())
}

#[test]
fn a_bad_secret_line_is_not_repeated() -> TestResult {
    let s = Setup::new("check_line", "")?;
    let out = s
        .cli("check", &[])
        .arg(s.dir.join("collection"))
        .envs([("APICRAFT_SECRETS", "a=b\nfixture-secret")])
        .output()?;
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        error.contains("line 2 of APICRAFT_SECRETS") && !error.contains("fixture"),
        "{error}"
    );
    Ok(())
}
