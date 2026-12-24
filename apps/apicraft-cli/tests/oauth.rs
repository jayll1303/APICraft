//! An OAuth 2 login from the command line, with real processes. The test plays the browser and
//! the authorization server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GRANT: &str = r#"{"access_token":"cli-access-token","refresh_token":"cli-refresh-token","token_type":"Bearer","expires_in":3600}"#;

/// Answers every request, as the token endpoint or as the API.
fn serve(listener: &TcpListener) {
    for socket in listener.incoming().flatten() {
        let mut reader = BufReader::new(socket);
        let (mut head, mut length) = (String::new(), 0);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap_or(0);
            }
            head.push_str(&line);
        }
        let _ = reader.read_exact(&mut vec![0; length]);
        let (status, body) = if head.starts_with("POST /token ") {
            (200, GRANT)
        } else if head.contains("Bearer cli-access-token") {
            (200, "{}")
        } else {
            (401, "{}")
        };
        let _ = write!(
            reader.into_inner(),
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}

struct Folder(PathBuf);

impl Folder {
    fn cli(&self, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"));
        cli.args(args)
            .current_dir(&self.0)
            .envs([
                ("APICRAFT_CONFIG_DIR", self.0.join("config")),
                // Never the keychain of whoever runs the tests.
                ("APICRAFT_SECRET_STORE", PathBuf::from("file")),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cli
    }

    /// Whether the call succeeded, and what it printed.
    fn call(&self, args: &[&str]) -> std::io::Result<(bool, String)> {
        let out = self.cli(args).output()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        Ok((out.status.success(), text))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_person_signs_in_and_later_calls_use_the_token() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let server = format!("http://{}", listener.local_addr()?);
    std::thread::spawn(move || serve(&listener));
    let dir = std::env::temp_dir().join(format!("apicraft_cli_oauth_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("collection/environments"))?;
    std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"CLI"}"#)?;
    let environment = dir.join("collection/environments").join("dev.bru");
    std::fs::write(environment, "vars {\n  a: 1\n}\n")?;
    std::fs::write(
        dir.join("collection/get.bru"),
        format!(
            "meta {{\n  name: Get\n}}\n\nget {{\n  url: {server}/api\n  auth: oauth2\n}}\n\n\
             auth:oauth2 {{\n  grant_type: authorization_code\n  \
             authorization_url: {server}/authorize\n  access_token_url: {server}/token\n  \
             client_id: cli\n}}\n"
        ),
    )?;
    let folder = Folder(dir);

    let run = ["run", "collection", "get.bru"];
    let (passed, shown) = folder.call(&run)?;
    assert!(!passed && shown.contains("apicraft-cli oauth"), "{shown}");

    let mut login = folder
        .cli(&["oauth", "collection", "login", "get.bru", "--no-browser"])
        .spawn()?;
    let mut stderr = BufReader::new(login.stderr.take().ok_or("no stderr")?);
    let address = loop {
        let mut line = String::new();
        if stderr.read_line(&mut line)? == 0 {
            return Err("no address to sign in at".into());
        }
        if line.starts_with("http") {
            break line.trim().to_string();
        }
    };
    let value = |name: &str| {
        let query = address.split_once('?').map_or("", |(_, q)| q);
        let mut pairs = query.split('&').filter_map(|p| p.split_once('='));
        pairs
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.replace("%3A", ":").replace("%2F", "/"))
            .ok_or("missing in the address")
    };
    let back = value("redirect_uri")?;
    let (host, path) = back
        .strip_prefix("http://")
        .and_then(|r| r.split_once('/'))
        .ok_or("odd redirect URI")?;
    let mut browser = TcpStream::connect(host)?;
    write!(
        browser,
        "GET /{path}?code=1&state={} HTTP/1.1\r\nHost: {host}\r\n\r\n",
        value("state")?
    )?;
    let mut page = String::new();
    browser.read_to_string(&mut page)?;
    assert!(page.contains("You can close this page"), "{page}");
    let done = login.wait_with_output()?;
    let shown = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(
        done.status.success() && shown.contains("credentials: expires in"),
        "{shown}"
    );
    assert!(!shown.contains("cli-access-token"));

    let (passed, shown) = folder.call(&run)?;
    assert!(passed, "{shown}");
    let (_, shown) = folder.call(&["oauth", "collection"])?;
    assert!(
        shown.contains("1 stored for dev") && shown.contains("can be refreshed"),
        "{shown}"
    );
    let (_, shown) = folder.call(&["oauth", "collection", "logout"])?;
    assert!(shown.contains("0 stored for dev"), "{shown}");
    assert!(!folder.call(&run)?.0);
    Ok(())
}
