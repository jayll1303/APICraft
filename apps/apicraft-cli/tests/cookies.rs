//! The cookie file shared by real `apicraft-cli` processes.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server whose `/set/<name>` sets the cookie `<name>`, and whose other paths return the
/// request's `Cookie` header.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(socket);
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                let mut cookie = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("cookie")
                    {
                        cookie = v.trim().to_string();
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or_default();
                let set = path
                    .strip_prefix("/set/")
                    .map(|name| format!("Set-Cookie: {name}=value-{name}; Path=/\r\n"))
                    .unwrap_or_default();
                let _ = write!(
                    reader.into_inner(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n{set}\r\n{cookie}",
                    cookie.len()
                );
            });
        }
    });
    Ok(port)
}

struct Setup {
    dir: PathBuf,
}

impl Setup {
    /// A collection with one request per path, named by the path's last part.
    fn new(tag: &str, paths: &[String]) -> Result<Self, Box<dyn std::error::Error>> {
        let port = serve()?;
        let dir = std::env::temp_dir().join(format!("apicraft_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("collection"))?;
        std::fs::write(dir.join("collection/bruno.json"), r#"{"name":"CLI"}"#)?;
        for path in paths {
            let name = path.rsplit('/').next().unwrap_or_default();
            std::fs::write(
                dir.join(format!("collection/{name}.bru")),
                format!(
                    "meta {{\n  name: {name}\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: http://127.0.0.1:{port}{path}\n  body: none\n  auth: none\n}}\n"
                ),
            )?;
        }
        Ok(Self { dir })
    }

    fn cli(&self, command: &str, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"));
        cli.arg(command)
            .arg(self.dir.join("collection"))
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

    fn run(&self, command: &str, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        Ok(checked(&self.cli(command, args).output()?)?)
    }

    /// The one cookie file in the config folder.
    fn cookie_file(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        for entry in std::fs::read_dir(self.dir.join("config/cookies"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                return Ok(path);
            }
        }
        Err("no cookie file".into())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn checked(out: &Output) -> Result<String, String> {
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{text}{}", String::from_utf8_lossy(&out.stderr)))
    }
}

#[test]
fn a_second_process_continues_the_session() -> TestResult {
    let s = Setup::new("session", &["/set/sid".into(), "/me".into()])?;
    s.run("run", &["sid.bru"])?;
    assert!(s.run("run", &["me.bru"])?.contains("sid=value-sid"));
    assert!(s.run("cookies", &["clear"])?.contains('1'));
    assert!(!s.run("run", &["me.bru"])?.contains("sid="));
    Ok(())
}

#[test]
fn processes_writing_at_once_lose_nothing() -> TestResult {
    let names: Vec<String> = (0..12).map(|n| format!("c{n}")).collect();
    let paths: Vec<String> = names.iter().map(|n| format!("/set/{n}")).collect();
    let s = Setup::new("writers", &paths)?;
    for round in 0..3 {
        s.run("cookies", &["clear"])?;
        let running = names
            .iter()
            .map(|n| s.cli("run", &[&format!("{n}.bru")]).spawn())
            .collect::<Result<Vec<_>, _>>()?;
        for child in running {
            checked(&child.wait_with_output()?)?;
        }
        let stored = std::fs::read_to_string(s.cookie_file()?)?;
        let lost: Vec<&String> = names
            .iter()
            .filter(|name| !stored.contains(&format!("value-{name}\"")))
            .collect();
        assert!(lost.is_empty(), "round {round} lost {lost:?}");
    }

    // Turned off while others write: it stays off.
    let mut running = names
        .iter()
        .map(|n| s.cli("run", &[&format!("{n}.bru")]).spawn())
        .collect::<Result<Vec<_>, _>>()?;
    running.push(s.cli("cookies", &["off"]).spawn()?);
    for child in running {
        checked(&child.wait_with_output()?)?;
    }
    let stored = std::fs::read_to_string(s.cookie_file()?)?;
    assert!(stored.replace(' ', "").contains("\"enabled\":false"));
    Ok(())
}

/// Not a test of its own: holds the lock named by `APICRAFT_TEST_LOCK` until it is killed.
#[test]
#[ignore = "run by a_killed_process_leaves_no_lock"]
fn hold_the_lock() -> TestResult {
    let Some(path) = std::env::var_os("APICRAFT_TEST_LOCK") else {
        return Ok(());
    };
    let path = Path::new(&path);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.lock()?;
    std::fs::write(path.with_extension("held"), "")?;
    std::thread::sleep(std::time::Duration::from_secs(60));
    drop(file);
    Ok(())
}

#[test]
fn a_killed_process_leaves_no_lock() -> TestResult {
    let s = Setup::new("killed", &["/set/sid".into()])?;
    s.run("run", &["sid.bru"])?;
    let file = s.cookie_file()?;
    let lock = file.with_extension("lock");
    let held = lock.with_extension("held");
    let mut holder = Command::new(std::env::current_exe()?)
        .args(["--exact", "hold_the_lock", "--ignored"])
        .envs([("APICRAFT_TEST_LOCK", &lock)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..1000 {
        if held.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // While it lives, a change waits for a while and then says why it was not made.
    let refused = s.run("cookies", &["clear"]);
    let kept = std::fs::read_to_string(&file)?.contains("value-sid");
    holder.kill()?;
    holder.wait()?;
    assert!(
        refused.is_err_and(|e| e.to_string().contains("another APICraft process")),
        "the change did not wait"
    );
    assert!(kept);
    s.run("cookies", &["clear"])?;
    assert!(!std::fs::read_to_string(&file)?.contains("value-sid"));
    Ok(())
}
