//! What becomes of a session while a run is open: a WebSocket may stay open for an hour, and the
//! session is changed meanwhile by a person or by other runs.

use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::stream_tests::{COOKIE, Setup, TestResult};

/// An open WebSocket, answered from another thread as in the app.
struct Open {
    live: Live,
    run: JoinHandle<RunResult>,
}

impl Open {
    fn close(self) -> Result<RunResult, &'static str> {
        self.live.stop();
        self.run.join().map_err(|_| "the run failed")
    }
}

fn write(s: &mut Setup, file: &str, text: &str) -> TestResult {
    std::fs::write(s.dir.join("collection").join(file), text)?;
    s.session.dispatch(EngineCommand::ReloadCollection)?;
    Ok(())
}

/// Opens a WebSocket whose request has `scripts`, and waits until it is open.
fn open(s: &mut Setup, scripts: &str) -> Result<Open, Box<dyn std::error::Error>> {
    let port = s.port;
    let text = format!(
        "meta {{\n  name: ws\n  type: ws\n}}\n\nws {{\n  url: ws://127.0.0.1:{port}/\n  body: ws\n  \
         auth: none\n}}\n\nbody:ws {{\n  type: text\n  content: '''\n    hi\n  '''\n}}\n{scripts}"
    );
    write(s, "ws.bru", &text)?;
    let mut plan = s.session.plan_run(Path::new("ws.bru"), None)?;
    let (news, heard) = channel();
    let news = Mutex::new(news);
    plan.live.sink = Some(Arc::new(move |n| {
        if let (StreamNews::Message(m), Ok(news)) = (n, news.lock())
            && !m.sent
        {
            let _ = news.send(());
        }
    }));
    let live = plan.live.clone();
    let transport = s.session.transport();
    let run = std::thread::spawn(move || plan.execute(transport.as_ref()));
    heard.recv_timeout(Duration::from_secs(20))?;
    Ok(Open { live, run })
}

/// Sends an ordinary request whose script is `script`.
fn send(s: &mut Setup, script: &str) -> TestResult {
    let port = s.port;
    let text = format!(
        "meta {{\n  name: r\n}}\n\nget {{\n  url: http://127.0.0.1:{port}/\n  auth: none\n}}\n\n\
         script:post-response {{\n  {script}\n}}\n"
    );
    write(s, "r.bru", &text)?;
    let out = s.run(json!({}))?;
    assert_eq!(out["error"], Value::Null, "{out}");
    assert_eq!(out["script_errors"], json!([]), "{out}");
    Ok(())
}

fn set(s: &mut Setup, env: &str, key: &str, value: &str) -> TestResult {
    let args = json!({"name": env, "key": key, "value": value});
    s.session.dispatch_json("env.set_var", &args)?;
    Ok(())
}

fn select(s: &mut Setup, env: &str) -> TestResult {
    s.session
        .dispatch_json("env.select", &json!({"name": env}))?;
    Ok(())
}

/// A session with `prod`, which is active, and `local`, whose `baseUrl` differ.
fn two_environments(tag: &str) -> Result<Setup, Box<dyn std::error::Error>> {
    let mut s = Setup::new(tag, "{}")?;
    s.session
        .dispatch_json("env.create", &json!({"name": "prod"}))?;
    set(&mut s, "local", "baseUrl", "http://localhost:1")?;
    set(&mut s, "prod", "baseUrl", "https://prod.invalid")?;
    select(&mut s, "prod")?;
    Ok(s)
}

fn runtime<'s>(s: &'s Setup, key: &str) -> Option<&'s str> {
    s.session.runtime_vars().get(key).map(String::as_str)
}

fn value(s: &Setup, env: &str, key: &str) -> Option<String> {
    s.session.environment_values(env).get(key).cloned()
}

/// Whether the log of `result` says that the newer value of `key` was kept.
fn tells(result: &RunResult, key: &str) -> bool {
    let start = format!("'{key}' was changed while this request was open");
    result.report.logs.iter().any(|l| l.starts_with(&start))
}

const SETS: &str = "\nscript:pre-request {\n  vars.set(\"early\", \"1\");\n  \
                    env.set(\"envEarly\", \"1\");\n}\n\n\
                    script:post-response {\n  vars.set(\"late\", \"1\");\n  \
                    env.set(\"envLate\", \"1\");\n}\n";

#[test]
fn a_variable_set_beside_an_open_socket_stays() -> TestResult {
    let mut s = Setup::new("overlap_vars", "{}")?;
    let socket = open(&mut s, "")?;
    let token = json!({"key": "token", "value": "from-login"});
    s.session.dispatch_json("vars.set", &token)?;
    let mut result = socket.close()?;
    assert!(result.cancelled);
    s.session.apply_run(&mut result);
    assert_eq!(runtime(&s, "token"), Some("from-login"));
    assert_eq!(result.report.logs, Vec::<String>::new());
    Ok(())
}

#[test]
fn an_environment_edited_beside_an_open_socket_stays_edited() -> TestResult {
    let mut s = Setup::new("overlap_edit", "{}")?;
    set(&mut s, "local", "baseUrl", "http://old")?;
    set(&mut s, "local", "extra", "1")?;
    let socket = open(&mut s, "")?;
    set(&mut s, "local", "baseUrl", "http://new")?;
    let renewed = json!({"key": "named", "value": "fixture-renewed", "secret": true});
    s.session.dispatch_json("env.set_var", &renewed)?;
    s.session
        .dispatch_json("env.remove_var", &json!({"key": "extra"}))?;
    s.session.apply_run(&mut socket.close()?);
    assert_eq!(value(&s, "local", "baseUrl").as_deref(), Some("http://new"));
    assert!(value(&s, "local", "named").as_deref() == Some("fixture-renewed"));
    assert_eq!(value(&s, "local", "extra"), None);
    // A later edit of the file is not covered by a value of the run either.
    write(
        &mut s,
        "environments/local.bru",
        "vars {\n  baseUrl: http://newest\n}\n",
    )?;
    let now = value(&s, "local", "baseUrl");
    assert_eq!(now.as_deref(), Some("http://newest"));
    Ok(())
}

#[test]
fn values_go_to_the_environment_the_run_was_started_in() -> TestResult {
    let mut s = two_environments("overlap_switch")?;
    let socket = open(&mut s, SETS)?;
    select(&mut s, "local")?;
    let before = s.session.environment_values("local");
    s.session.apply_run(&mut socket.close()?);
    assert_eq!(s.session.active_environment_name(), Some("local"));
    assert_eq!(s.session.active_vars(), before);
    assert_eq!(before["baseUrl"], "http://localhost:1");
    for key in ["envEarly", "envLate"] {
        assert_eq!(value(&s, "prod", key).as_deref(), Some("1"));
    }
    // Runtime variables belong to no environment.
    assert_eq!(
        (runtime(&s, "early"), runtime(&s, "late")),
        (Some("1"), Some("1"))
    );
    // Cookies went to the environment as well, and the history has the run.
    let jar = s.session.dispatch_json("cookies.list", &json!({}))?;
    assert_eq!(jar["cookies"], json!([]));
    select(&mut s, "prod")?;
    let jar = s.session.dispatch_json("cookies.list", &json!({}))?;
    assert_eq!(jar["cookies"][0]["name"], "sid", "{jar}");
    assert_eq!(s.session.history().len(), 1);
    Ok(())
}

#[test]
fn what_a_person_changed_while_it_was_open_wins_and_the_log_says_so() -> TestResult {
    let mut s = Setup::new("overlap_conflict", "{}")?;
    set(&mut s, "local", "envEarly", "0")?;
    let socket = open(&mut s, SETS)?;
    for key in ["early", "late"] {
        let mine = json!({"key": key, "value": "mine"});
        s.session.dispatch_json("vars.set", &mine)?;
    }
    // Also when it is the value that was there before.
    set(&mut s, "local", "envEarly", "0")?;
    set(&mut s, "local", "envLate", "mine")?;
    let mut result = socket.close()?;
    s.session.apply_run(&mut result);
    let both = (runtime(&s, "early"), runtime(&s, "late"));
    assert_eq!(both, (Some("mine"), Some("mine")));
    assert_eq!(value(&s, "local", "envEarly").as_deref(), Some("0"));
    assert_eq!(value(&s, "local", "envLate").as_deref(), Some("mine"));
    for key in ["early", "late", "envEarly", "envLate"] {
        assert!(tells(&result, key), "{key}: {:?}", result.report.logs);
    }

    // The next run starts from there, and its scripts count again.
    let mut result = open(&mut s, SETS)?.close()?;
    s.session.apply_run(&mut result);
    let both = (runtime(&s, "early"), runtime(&s, "late"));
    assert_eq!(both, (Some("1"), Some("1")));
    assert_eq!(value(&s, "local", "envLate").as_deref(), Some("1"));
    assert_eq!(result.report.logs, Vec::<String>::new());

    // What a person removes is not there again.
    let socket = open(&mut s, SETS)?;
    s.session
        .dispatch_json("env.remove_var", &json!({"key": "envLate"}))?;
    let mut result = socket.close()?;
    s.session.apply_run(&mut result);
    assert_eq!(value(&s, "local", "envLate"), None);
    Ok(())
}

#[test]
fn cleared_variables_and_cookies_do_not_come_back() -> TestResult {
    let mut s = Setup::new("overlap_clear", "{}")?;
    let kept = json!({"key": "kept", "value": "1"});
    s.session.dispatch_json("vars.set", &kept)?;
    let socket = open(&mut s, SETS)?;
    assert!(s.session.cookies.values().iter().any(|(_, v)| v == COOKIE));
    s.session.dispatch_json("vars.clear", &json!({}))?;
    s.session.dispatch_json("cookies.clear", &json!({}))?;
    s.session.apply_run(&mut socket.close()?);
    assert_eq!((runtime(&s, "kept"), runtime(&s, "early")), (None, None));
    // This one was set after they were cleared.
    assert_eq!(runtime(&s, "late"), Some("1"));
    let jar = s.session.dispatch_json("cookies.list", &json!({}))?;
    assert_eq!(jar["cookies"], json!([]));
    Ok(())
}

#[test]
fn nothing_goes_to_another_environment_when_its_own_is_gone() -> TestResult {
    // Deleted, renamed, and replaced by another one with the same name.
    for (tag, renamed, again) in [
        ("deleted", false, false),
        ("renamed", true, false),
        ("replaced", true, true),
    ] {
        let mut s = two_environments(&format!("overlap_{tag}"))?;
        send(&mut s, "env.set(\"before\", \"1\");")?;
        assert_eq!(value(&s, "prod", "before").as_deref(), Some("1"));
        let socket = open(&mut s, SETS)?;
        let dir = s.dir.join("collection/environments");
        let text = std::fs::read_to_string(dir.join("prod.bru"))?;
        std::fs::remove_file(dir.join("prod.bru"))?;
        if renamed {
            write(&mut s, "environments/old.bru", &text)?;
        }
        s.session.dispatch(EngineCommand::ReloadCollection)?;
        if again {
            write(&mut s, "environments/prod.bru", "vars {\n  a: 1\n}\n")?;
        }
        select(&mut s, "local")?;
        let mut result = socket.close()?;
        s.session.apply_run(&mut result);
        for env in ["local", "old", "prod"] {
            for key in ["envEarly", "envLate", "before"] {
                assert_eq!(value(&s, env, key), None, "{tag}: {key} in {env}");
            }
        }
        let now = value(&s, "local", "baseUrl");
        assert_eq!(now.as_deref(), Some("http://localhost:1"));
        let logs = &result.report.logs;
        assert!(
            logs.iter().any(|l| l.contains("'prod' is gone")),
            "{logs:?}"
        );
        assert_eq!(runtime(&s, "late"), Some("1"));
    }
    Ok(())
}

#[test]
fn a_run_of_a_closed_collection_changes_nothing_in_the_next() -> TestResult {
    let mut s = Setup::new("overlap_closed", "{}")?;
    let socket = open(&mut s, SETS)?;
    // Another one with an environment of the same name, or the same one again.
    let other = s.dir.join("other");
    std::fs::create_dir_all(other.join("environments"))?;
    std::fs::write(other.join("bruno.json"), r#"{"name":"O"}"#)?;
    std::fs::write(other.join("environments/local.bru"), "vars {\n  a: 1\n}\n")?;
    s.session
        .dispatch(EngineCommand::OpenCollection { path: other })?;
    let before = s.session.active_vars();
    let mut result = socket.close()?;
    assert!(!s.session.is_run_here(&result));
    s.session.apply_run(&mut result);
    assert_eq!(s.session.active_vars(), before);
    assert_eq!(s.session.runtime_vars(), &BTreeMap::new());
    assert_eq!(s.session.history(), []);
    let path = s.dir.join("collection");
    s.session.dispatch(EngineCommand::OpenCollection { path })?;
    s.session.apply_run(&mut result);
    assert_eq!(s.session.runtime_vars(), &BTreeMap::new());
    // What it received is still hidden.
    assert!(!s.session.redactor().clean(COOKIE).contains(COOKIE));
    Ok(())
}

#[test]
fn overlapping_runs_do_not_undo_each_other() -> TestResult {
    let mut s = Setup::new("overlap_runs", "{}")?;
    let both = |key: &str, value: &str| {
        format!("vars.set(\"{key}\", \"{value}\"); env.set(\"{key}\", \"{value}\");")
    };
    let script = format!(
        "\nscript:pre-request {{\n  {} {}\n}}\n\nscript:post-response {{\n  {}\n}}\n",
        both("token", "from-socket"),
        both("mine", "1"),
        both("last", "from-socket"),
    );
    let first = open(&mut s, &script)?;
    let second = open(&mut s, "")?;
    // A login in another tab, after the first script of the socket.
    send(
        &mut s,
        &format!(
            "{} {} {}",
            both("token", "from-login"),
            both("theirs", "1"),
            both("last", "from-login")
        ),
    )?;
    let mut result = first.close()?;
    s.session.apply_run(&mut result);
    s.session.apply_run(&mut second.close()?);
    for (key, expected) in [
        // Set last by the login, though the socket ended after it.
        ("token", "from-login"),
        ("mine", "1"),
        ("theirs", "1"),
        // Set last by the socket.
        ("last", "from-socket"),
    ] {
        assert_eq!(runtime(&s, key), Some(expected), "{key}");
        assert_eq!(value(&s, "local", key).as_deref(), Some(expected), "{key}");
    }
    assert_eq!(s.session.history().len(), 3);
    Ok(())
}

#[test]
fn a_run_planned_before_the_last_one_was_taken_in_still_counts() -> TestResult {
    let mut s = Setup::new("overlap_late", "{}")?;
    let transport = s.session.transport();
    let plan = |s: &mut Setup, value: &str| {
        send(s, &format!("env.set(\"token\", \"{value}\");")).and_then(|()| {
            s.session
                .dispatch_json("env.remove_var", &json!({"key": "token"}))?;
            Ok(s.session.plan_run(Path::new("r.bru"), None)?)
        })
    };
    // The app takes in a result a moment after the run has ended.
    let mut first = plan(&mut s, "first")?.execute(transport.as_ref());
    let mut second = s.session.plan_run(Path::new("r.bru"), None)?;
    second.post_scripts = vec![String::from("env.set(\"token\", \"second\");")];
    s.session.apply_run(&mut first);
    assert_eq!(value(&s, "local", "token").as_deref(), Some("first"));
    let mut second = second.execute(transport.as_ref());
    s.session.apply_run(&mut second);
    assert_eq!(value(&s, "local", "token").as_deref(), Some("second"));
    assert_eq!(second.report.logs, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_secret_another_program_renewed_stays() -> TestResult {
    let mut s = Setup::new("overlap_program", "{}")?;
    let script = "\nscript:post-response {\n  env.set(\"named\", \"from-script\");\n}\n";
    let socket = open(&mut s, script)?;
    // The app, while the agent's program has the socket open.
    let other = SecretStore::at(s.dir.join("secrets.json"), Err(String::from("a test")));
    other.set("local", "named", "fixture-renewed")?;
    let mut result = socket.close()?;
    s.session.apply_run(&mut result);
    assert!(value(&s, "local", "named").as_deref() == Some("fixture-renewed"));
    assert!(tells(&result, "named"), "{:?}", result.report.logs);
    // Without that, the script counts.
    let mut result = open(&mut s, script)?.close()?;
    s.session.apply_run(&mut result);
    assert_eq!(value(&s, "local", "named").as_deref(), Some("from-script"));
    Ok(())
}

#[test]
fn variables_given_for_a_run_end_with_it_unless_a_script_changes_them() -> TestResult {
    let mut s = Setup::new("overlap_given", "{}")?;
    let old = json!({"key": "old", "value": "0"});
    s.session.dispatch_json("vars.set", &old)?;
    send(
        &mut s,
        "vars.set(\"changed\", vars.get(\"changed\") + \"!\");",
    )?;
    s.run(json!({"vars": {"old": "1", "new": "1", "changed": "1"}}))?;
    let now = ["old", "new", "changed"].map(|key| runtime(&s, key));
    assert_eq!(now, [Some("0"), None, Some("1!")]);
    Ok(())
}

#[test]
fn saved_assertions_keep_what_was_edited_in_the_file_meanwhile() -> TestResult {
    let mut s = Setup::new("overlap_file", "{}")?;
    send(&mut s, "vars.set(\"a\", \"1\");")?;
    let file = s.dir.join("collection/r.bru");
    let edited = std::fs::read_to_string(&file)?.replace("\"a\"", "\"edited\"");
    std::fs::write(&file, edited)?;
    let args = json!({"path": "r.bru", "save": true});
    s.session
        .dispatch_json("request.suggest_assertions", &args)?;
    let text = std::fs::read_to_string(&file)?;
    assert!(
        text.contains("edited") && text.contains("res.status"),
        "{text}"
    );
    Ok(())
}
