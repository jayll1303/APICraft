//! What `apicraft-cli` says and does about secrets without a keychain, with real processes.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Setup {
    dir: PathBuf,
}

impl Setup {
    fn new(tag: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("apicraft_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection/environments"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"CLI"}"#)?;
        std::fs::write(
            dir.join("collection/environments/dev.bru"),
            "vars {\n  a: 1\n}\n",
        )?;
        std::fs::write(
            dir.join("collection/get.bru"),
            "meta {\n  name: Get\n}\n\nget {\n  url: http://localhost:1/?k={{token}}\n}\n",
        )?;
        Ok(Self { dir })
    }

    fn cli(&self, args: &[&str]) -> std::io::Result<Output> {
        Command::new(env!("CARGO_BIN_EXE_apicraft-cli"))
            .args(args)
            .current_dir(&self.dir)
            .envs([
                ("APICRAFT_CONFIG_DIR", self.dir.join("config")),
                // Never the keychain of whoever runs the tests.
                ("APICRAFT_SECRET_STORE", PathBuf::from("file")),
            ])
            .stdin(Stdio::null())
            .output()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_plain_file_is_announced_and_limits_hold() -> TestResult {
    let s = Setup::new("secrets")?;
    let quiet = s.cli(&["secrets", "collection"])?;
    assert_eq!(
        text(&quiet.stdout),
        "No secrets are stored.\n0 stored, 0 limited\n"
    );
    assert!(quiet.stderr.is_empty(), "{}", text(&quiet.stderr));

    let set = s.cli(&[
        "exec",
        "env.set_var",
        r#"{"key":"token","value":"hunter2-value","secret":true}"#,
        "--collection",
        "collection",
    ])?;
    let warning = text(&set.stderr);
    assert!(set.status.success(), "{warning}");
    assert!(warning.contains("plain text file"), "{warning}");
    assert!(warning.contains("APICRAFT_SECRET_STORE"), "{warning}");
    assert!(!warning.contains("hunter2-value"));

    let limit = ["secrets", "collection", "limit", "--name", "token"];
    assert!(!s.cli(&limit)?.status.success(), "no host given");
    let out = s.cli(&[&limit[..], &["--domain", "API.test,*.x.test"]].concat())?;
    let shown = text(&out.stdout);
    assert!(
        shown.contains("token (dev): only to api.test, *.x.test"),
        "{shown}"
    );
    assert!(text(&out.stderr).contains("plain text file"));

    let run = s.cli(&["run", "collection", "get.bru"])?;
    assert!(!run.status.success());
    let shown = text(&run.stdout);
    assert!(
        shown.contains("may only be sent to api.test, *.x.test, not to localhost"),
        "{shown}"
    );

    let out = s.cli(&["secrets", "collection", "unlimit", "--name", "token"])?;
    assert!(text(&out.stdout).contains("1 stored, 0 limited"));
    Ok(())
}
