//! `apicraft-cli`: APICraft without a window. Every subcommand dispatches engine commands, the
//! same ones the desktop app and the MCP server use.

mod check;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use apicraft_engine::EngineError;
use apicraft_engine::{
    ActivityEntry, COMMAND_CATALOG, Change, CommandOutput, CookieView, EngineCommand,
    EngineSession, ImportReport, MAX_STREAM_COUNT, RunComparison, RunReport, RunnerReport,
    StreamLimits, StreamNews, TokenView, system_browser, system_keychain,
};
use serde_json::{Value, json};

const USAGE: &str = "\
APICraft CLI — a local-first API client for .bru collections

Usage:
  apicraft-cli run <collection> <request.bru> [options]   Send one request
  apicraft-cli runner <collection> [--folder <dir>] [--bail] [options]
                                                          Send every request in order
  apicraft-cli list <collection>                          List requests
  apicraft-cli curl <collection> <request.bru> [--env <name>]
                                                          Print a request as curl
  apicraft-cli diff <collection> [--folder <dir>] [--env <name>]
                                                          Compare responses with their snapshots
  apicraft-cli check <collection> [--folder <dir>] [--report <file.md>] [--fail-on-changes]
                                                          Run and compare in one go, for CI: the
                                                          result has no values from responses
  apicraft-cli import <collection> <file>... [--folder <dir>] [--env <name>] [--overwrite]
                                                          Add requests from an OpenAPI file, a
                                                          Postman collection and its environments,
                                                          or an Insomnia export
                                                          (creates the collection if needed)
  apicraft-cli cookies <collection> [list|clear|on|off] [--env <name>]
                       [--domain <domain>] [--name <name>] [--reveal]
                                                          Show, clear or turn off the cookies
                                                          kept between requests
  apicraft-cli secrets <collection> [status|limit|unlimit|reset] [--env <name>]
                       [--name <secret>] [--domain <host,...>]
                                                          Show where secrets are kept, limit one
                                                          to some hosts, or start again when the
                                                          system keychain has lost them
  apicraft-cli oauth <collection> [status|logout] [--env <name>] [--name <token>]
  apicraft-cli oauth <collection> login <request.bru> [--env <name>] [--no-browser]
                                                          Show or forget OAuth 2 tokens, or get
                                                          a new one for a request
  apicraft-cli exec <command.id> ['<json args>'] [--collection <dir>] [--env <name>]
                                                          Run one engine command, JSON out
  apicraft-cli activity [--limit <n>]                     Show what agents did: requests, what was
                                                          blocked and why, what a person approved
  apicraft-cli activity compare <id>                      Compare an agent request's response with
                                                          its previous run
  apicraft-cli control [--collection <dir>] [--agent]     JSON control channel on stdin/stdout
  apicraft-cli mcp [--collection <dir>]                   MCP server on stdin/stdout (agent mode)
  apicraft-cli commands                                   List engine commands

Options:
  --env <name>        Environment to use (default: the first one)
  --var <key=value>   Set a runtime variable (repeatable)
  --json              Print the result as JSON
  --insecure          Do not check TLS certificates
  --timeout <secs>    Request timeout (default 30)
  --max-time <secs>   `run`: listen to a stream (server-sent events, WebSocket) this long
                      (default: the request timeout)
  --max-events <n>    `run`: stop a stream after this many events or received
                      messages (at most 10000)
  --agent             Agent mode for `control`: apply apicraft.policy.json, redact
                      secrets, log activity (always on for `mcp`)
  --no-browser        Print the address to sign in at, and do not open it
  --approval-timeout <secs>
                      How long an agent request waits for a person's approval (default 120)
  --agent-name <name> What the activity log calls the agent of `control` or `mcp`
                      (default for `mcp`: the name the client gives)

Environment:
  APICRAFT_SECRETS    Secret variables for this run, one NAME=value per line. A value with
                      several lines goes between a line NAME<<END and a line END

Secrets are kept in the system keychain. Without one, or with APICRAFT_SECRET_STORE=file, they
stay in a plain text file in your config folder, and a warning says so.

`run`, `runner` and `check` exit with status 1 when a request fails or a check does not pass;
`diff` when a response differs from its snapshot, and so does `check --fail-on-changes`.";

#[derive(Debug, Default)]
struct Opts {
    positional: Vec<String>,
    env: Option<String>,
    vars: Vec<(String, String)>,
    json: bool,
    insecure: bool,
    timeout: Option<u64>,
    max_time: Option<u64>,
    max_events: Option<usize>,
    folder: Option<String>,
    bail: bool,
    collection: Option<String>,
    agent: bool,
    approval_timeout: Option<u64>,
    agent_name: Option<String>,
    limit: Option<usize>,
    overwrite: bool,
    report: Option<PathBuf>,
    fail_on_changes: bool,
    domain: Option<String>,
    name: Option<String>,
    reveal: bool,
    no_browser: bool,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--env" => o.env = Some(value("--env")?),
            "--var" => {
                let kv = value("--var")?;
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| format!("--var expects key=value, got '{kv}'"))?;
                o.vars.push((k.to_string(), v.to_string()));
            }
            "--json" => o.json = true,
            "--insecure" => o.insecure = true,
            "--bail" => o.bail = true,
            "--timeout" => {
                let t = value("--timeout")?;
                o.timeout = Some(t.parse().map_err(|_| format!("bad --timeout '{t}'"))?);
            }
            "--max-time" => {
                let t = value("--max-time")?;
                let secs = t.parse().ok().filter(|t| *t > 0);
                o.max_time = Some(secs.ok_or_else(|| format!("bad --max-time '{t}'"))?);
            }
            "--max-events" => {
                let n = value("--max-events")?;
                let count = n
                    .parse()
                    .ok()
                    .filter(|n| (1..=MAX_STREAM_COUNT).contains(n));
                o.max_events = Some(count.ok_or_else(|| {
                    format!("--max-events must be from 1 to {MAX_STREAM_COUNT}, got '{n}'")
                })?);
            }
            "--agent" => o.agent = true,
            "--agent-name" => o.agent_name = Some(value("--agent-name")?),
            "--limit" => {
                let n = value("--limit")?;
                o.limit = Some(n.parse().map_err(|_| format!("bad --limit '{n}'"))?);
            }
            "--overwrite" => o.overwrite = true,
            "--report" => o.report = Some(PathBuf::from(value("--report")?)),
            "--fail-on-changes" => o.fail_on_changes = true,
            "--reveal" => o.reveal = true,
            "--no-browser" => o.no_browser = true,
            "--domain" => o.domain = Some(value("--domain")?),
            "--name" => o.name = Some(value("--name")?),
            "--approval-timeout" => {
                let t = value("--approval-timeout")?;
                o.approval_timeout = Some(
                    t.parse()
                        .map_err(|_| format!("bad --approval-timeout '{t}'"))?,
                );
            }
            "--folder" => o.folder = Some(value("--folder")?),
            "--collection" => o.collection = Some(value("--collection")?),
            other if other.starts_with("--") => return Err(format!("unknown option '{other}'")),
            other => o.positional.push(other.to_string()),
        }
    }
    Ok(o)
}

/// Holds secret variables for a run, so they are on no command line.
const SECRETS_VAR: &str = "APICRAFT_SECRETS";

/// The secrets in `text`, one `NAME=value` per line. A value with several lines stands between
/// `NAME<<END` and `END`, where `END` is any text that is no line of the value. Errors never repeat
/// a line.
fn given_secrets(text: &str) -> Result<Vec<(String, String)>, EngineError> {
    let mut out = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((i, line)) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let wrong = |what: &str| {
            let line = i + 1;
            EngineError::InvalidArgs(format!("line {line} of {SECRETS_VAR} {what}"))
        };
        let several = line
            .split_once("<<")
            .filter(|(name, _)| !name.contains('='));
        let (name, value) = if let Some((name, end)) = several {
            let end = end.trim();
            if end.is_empty() {
                return Err(wrong("has nothing after <<: write NAME<<END"));
            }
            let mut value = Vec::new();
            loop {
                match lines.next() {
                    Some((_, line)) if line.trim_end() == end => break,
                    Some((_, line)) => value.push(line),
                    None => {
                        return Err(wrong(
                            "starts a value with several lines, but the line that ends it is \
                             missing",
                        ));
                    }
                }
            }
            (name, value.join("\n"))
        } else {
            let (name, value) = line.split_once('=').ok_or_else(|| {
                wrong(
                    "is not NAME=value. A value with several lines goes between a line NAME<<END \
                     and a line END",
                )
            })?;
            (name, value.trim().to_string())
        };
        if name.trim().is_empty() {
            return Err(wrong("has no name"));
        }
        out.push((name.trim().to_string(), value));
    }
    Ok(out)
}

fn session_for(o: &Opts, collection: Option<&str>) -> Result<EngineSession, EngineError> {
    let mut options = apicraft_engine::TransportOptions {
        verify_tls: !o.insecure,
        ..apicraft_engine::TransportOptions::default()
    };
    if let Some(t) = o.timeout {
        options.timeout = std::time::Duration::from_secs(t);
    }
    let mut session = EngineSession::with_options(options);
    session.set_keychain(system_keychain());
    let no_browser = o.no_browser;
    session.set_browser(std::sync::Arc::new(move |address| {
        eprintln!("Sign in at:\n{address}");
        if !no_browser && let Err(why) = system_browser()(address) {
            eprintln!("The browser could not be opened ({why}); open the address yourself.");
        }
        Ok(())
    }));
    if let Some(dir) = collection {
        session.dispatch(EngineCommand::OpenCollection {
            path: PathBuf::from(dir),
        })?;
        warn_about_secrets(&session);
        if let Some(env) = &o.env {
            session.dispatch(EngineCommand::SelectEnvironment {
                name: Some(env.clone()),
            })?;
        }
    }
    for (k, v) in &o.vars {
        session.dispatch(EngineCommand::SetVar {
            key: k.clone(),
            value: v.clone(),
        })?;
    }
    for (name, value) in given_secrets(&std::env::var(SECRETS_VAR).unwrap_or_default())? {
        session.give_secret(&name, &value);
    }
    Ok(session)
}

/// Says on stderr when secrets are in a plain file or cannot be read.
fn warn_about_secrets(session: &EngineSession) {
    let status = session.secret_status();
    if status.warning {
        eprintln!("warning: {}", status.message);
    }
}

/// Puts `session` in agent mode (after the collection and variables a person chose are set).
fn agent_mode(session: &mut EngineSession, o: &Opts) {
    session.enable_agent_mode();
    if let Some(t) = o.approval_timeout {
        session.set_approval_timeout(std::time::Duration::from_secs(t));
    }
    if let Some(name) = &o.agent_name {
        session.set_agent_name(name);
    }
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

fn print_report(r: &RunReport) {
    if let Some(sent) = &r.sent {
        println!("{} {}", sent.method, sent.url);
    }
    match (&r.response, &r.error) {
        (Some(resp), _) => println!(
            "→ {} {} · {} · {} ms · {} bytes",
            resp.status,
            resp.reason,
            resp.protocol(),
            resp.duration_ms,
            resp.body_bytes
        ),
        (None, Some(e)) => println!("✗ {e}"),
        (None, None) => {}
    }
    if let Some(stream) = r.response.as_ref().and_then(|resp| resp.stream) {
        println!(
            "  {} {} · {}",
            stream.count,
            stream.kind.name(),
            stream.end_text()
        );
    }
    if let Some(close) = r.response.as_ref().and_then(|resp| resp.close.as_ref()) {
        println!("  close code {} {}", close.code, close.reason);
    }
    if let (Some(_), Some(e)) = (&r.response, &r.error) {
        println!("  ✗ {e}");
    }
    for v in &r.unresolved {
        println!("  ! unresolved variable {{{{{v}}}}}");
    }
    for a in &r.assertions {
        let mark = if a.passed { "✓" } else { "✗" };
        println!("  {mark} {}: {} ({})", a.expression, a.expected, a.detail);
    }
    for t in &r.tests {
        let mark = if t.passed { "✓" } else { "✗" };
        match &t.error {
            Some(e) => println!("  {mark} {} — {e}", t.name),
            None => println!("  {mark} {}", t.name),
        }
    }
    for e in &r.script_errors {
        println!("  ✗ {e}");
    }
    for l in &r.logs {
        println!("  log: {l}");
    }
    // The events or messages of a stream were printed as they came.
    if let Some(resp) = r.response.as_ref().filter(|resp| resp.stream.is_none()) {
        println!("\n{}", resp.pretty_body());
    }
}

/// Prints what a stream sends as it arrives.
fn print_news(news: &StreamNews) {
    // A closed pipe is found when the report is printed.
    let _ = match news {
        StreamNews::Opened {
            status,
            reason,
            protocol,
        } => writeln!(io::stdout(), "→ {status} {reason} · {protocol} · listening"),
        StreamNews::Event(event) => {
            let id = event
                .id
                .as_ref()
                .map_or_else(String::new, |id| format!(" #{id}"));
            writeln!(
                io::stdout(),
                "[{:.3} s] {}{id}: {}",
                std::time::Duration::from_millis(event.at_ms).as_secs_f64(),
                event.event.as_deref().unwrap_or("message"),
                event.data
            )
        }
        StreamNews::Message(message) => writeln!(
            io::stdout(),
            "[{:.3} s] {}: {}",
            std::time::Duration::from_millis(message.at_ms).as_secs_f64(),
            if message.sent { "sent" } else { "received" },
            message.text
        ),
        StreamNews::NotSent(why) => writeln!(io::stdout(), "not sent: {why}"),
    };
}

fn print_runner(r: &RunnerReport) {
    for e in &r.entries {
        let mark = if e.passed { "✓" } else { "✗" };
        let status = e
            .status
            .map_or_else(|| String::from("---"), |s| s.to_string());
        let ms = e
            .duration_ms
            .map_or_else(String::new, |d| format!("{d} ms"));
        println!(
            "{mark} {status} {:<40} {ms:>8}  checks {}/{}",
            e.path.display(),
            e.passed_checks,
            e.passed_checks + e.failed_checks
        );
        if let Some(err) = &e.error {
            println!("    {err}");
        }
    }
    println!(
        "\n{} passed, {} failed, {} ms{}",
        r.passed,
        r.failed,
        r.duration_ms,
        if r.stopped_early {
            " (stopped at first failure)"
        } else {
            ""
        }
    );
}

fn print_import(r: &ImportReport, dir: &str) {
    let s = r.summary;
    println!("{}: {} requests imported into {dir}", r.title, s.imported);
    println!("  {} can run as they are", s.ready);
    println!("  {} miss variables", s.missing_variables);
    println!("  {} have scripts that do not run", s.unsupported_scripts);
    println!("environment: {}", r.environment);
    let others: Vec<&str> = r
        .environments
        .iter()
        .filter(|e| **e != r.environment)
        .map(String::as_str)
        .collect();
    if !others.is_empty() {
        println!("other environments: {}", others.join(", "));
    }
    if !r.needs_values.is_empty() {
        println!("set values for: {}", r.needs_values.join(", "));
    }
    if !r.kept_variables.is_empty() {
        println!(
            "kept your values (--overwrite replaces them): {}",
            r.kept_variables.join(", ")
        );
    }
    println!();
    for request in &r.requests {
        if request.ready {
            println!("  ✓ {}", request.path.display());
        } else {
            println!("  ! {}: {}", request.path.display(), request.attention());
        }
    }
    for path in &r.skipped {
        println!("  = {} (kept; --overwrite replaces it)", path.display());
    }
    if !r.unsupported.is_empty() {
        println!("\nnot converted:");
        for u in &r.unsupported {
            println!("  - [{}] {}: {}", u.kind, u.location, u.detail);
        }
    }
}

fn print_cookies(enabled: bool, environment: Option<&str>, cookies: &[CookieView]) {
    println!(
        "cookies are {}; {} stored for {}",
        if enabled { "on" } else { "off" },
        cookies.len(),
        environment.map_or_else(|| String::from("no environment"), |e| format!("'{e}'"))
    );
    for c in cookies {
        let scope = if c.host_only { "" } else { "*." };
        let mut notes = c.expires.map_or_else(
            || String::from("session"),
            |t| format!("expires {t} (Unix time)"),
        );
        if c.secure {
            notes.push_str(", Secure");
        }
        if c.http_only {
            notes.push_str(", HttpOnly");
        }
        println!(
            "  {scope}{}{}  {}={}  {notes}",
            c.domain, c.path, c.name, c.value
        );
    }
}

/// `cookies <collection> [list|clear|on|off]`.
fn cookies(session: &mut EngineSession, action: &str, o: &Opts) -> Result<(), String> {
    let command = match action {
        "list" => EngineCommand::ListCookies { reveal: o.reveal },
        "clear" => EngineCommand::ClearCookies {
            domain: o.domain.clone(),
            name: o.name.clone(),
        },
        "on" | "off" => EngineCommand::EnableCookies {
            enabled: action == "on",
        },
        other => {
            return Err(format!(
                "unknown cookies action '{other}' (list, clear, on or off)"
            ));
        }
    };
    let out = session.dispatch(command).map_err(|e| e.to_string())?;
    if o.json {
        println!("{}", to_json(&out));
        return Ok(());
    }
    match &out {
        CommandOutput::Cookies {
            enabled,
            environment,
            cookies,
        } => print_cookies(*enabled, environment.as_deref(), cookies),
        CommandOutput::CookiesCleared { removed } => println!("{removed} cookies removed"),
        _ => {}
    }
    Ok(())
}

/// How long ago `at` (Unix seconds) was.
fn ago(at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match now.saturating_sub(at) {
        s @ 0..60 => format!("{s} s ago"),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

fn print_activity(entries: &[ActivityEntry]) {
    if entries.is_empty() {
        println!("no agent has done anything yet");
    }
    for e in entries {
        println!(
            "{} {}  {}  {}{}",
            if e.ok { "✓" } else { "✗" },
            ago(e.at),
            e.agent.as_deref().unwrap_or("unnamed agent"),
            e.command,
            e.environment
                .as_ref()
                .map_or_else(String::new, |env| format!("  [{env}]"))
        );
        if e.requests.is_empty() {
            println!("    {}", e.detail);
        }
        for r in &e.requests {
            println!("    {} {}  {}", r.method, r.url, r.summary());
            if r.comparable {
                println!("      compare: apicraft-cli activity compare {}", r.id);
            }
        }
    }
}

fn print_comparison(c: &RunComparison) {
    println!("{} · {}", c.request.display(), ago(c.current.at));
    let Some(previous) = &c.previous else {
        println!("no earlier run to compare with");
        return;
    };
    println!(
        "compared with the run {} by {}",
        ago(previous.at),
        previous.agent.as_deref().unwrap_or("an unnamed agent")
    );
    if c.matches {
        println!("✓ no change");
    }
    print_changes(&c.changes);
    if c.hidden > 0 {
        println!("{} values are hidden and were not compared", c.hidden);
    }
}

fn print_changes(changes: &[Change]) {
    for c in changes {
        println!(
            "    {:<12} {}  {} → {}",
            c.kind,
            c.path,
            c.before.as_deref().unwrap_or("—"),
            c.after.as_deref().unwrap_or("—")
        );
    }
}

/// `activity [list|compare <id>]`.
fn activity(session: &mut EngineSession, o: &Opts) -> Result<(), String> {
    let command = match o.positional.first().map_or("list", String::as_str) {
        "list" => EngineCommand::AgentActivity {
            limit: o.limit.unwrap_or(20),
        },
        "compare" => EngineCommand::CompareRuns {
            id: o
                .positional
                .get(1)
                .cloned()
                .ok_or("missing <id>, see `apicraft-cli activity`")?,
        },
        other => {
            return Err(format!(
                "unknown activity action '{other}' (list or compare)"
            ));
        }
    };
    let out = session.dispatch(command).map_err(|e| e.to_string())?;
    match &out {
        _ if o.json => println!("{}", to_json(&out)),
        CommandOutput::Activity { entries } => print_activity(entries),
        CommandOutput::RunComparison(c) => print_comparison(c),
        _ => {}
    }
    Ok(())
}

/// `secrets <collection> [status|limit|unlimit|reset]`.
fn secrets(session: &mut EngineSession, action: &str, o: &Opts) -> Result<(), String> {
    if action == "reset" {
        session
            .dispatch(EngineCommand::ResetSecrets)
            .map_err(|e| e.to_string())?;
    } else if action != "status" {
        let hosts = match (action, &o.domain) {
            ("limit", Some(hosts)) if !hosts.trim().is_empty() => vec![hosts.clone()],
            ("limit", _) => return Err(String::from("limit needs --domain <host,...>")),
            ("unlimit", _) => Vec::new(),
            (other, _) => {
                return Err(format!(
                    "unknown secrets action '{other}' (status, limit, unlimit or reset)"
                ));
            }
        };
        let key = o
            .name
            .clone()
            .ok_or_else(|| format!("{action} needs --name <secret>"))?;
        session
            .dispatch(EngineCommand::LimitSecret {
                env: None,
                key,
                hosts,
            })
            .map_err(|e| e.to_string())?;
    }
    let out = session
        .dispatch(EngineCommand::SecretStatus)
        .map_err(|e| e.to_string())?;
    if o.json {
        println!("{}", to_json(&out));
    } else if let CommandOutput::Secrets(status) = &out {
        // A warning was already printed when the collection was opened.
        if !status.warning {
            println!("{}", status.message);
        }
        println!("{} stored, {} limited", status.count, status.limits.len());
        for limit in &status.limits {
            println!(
                "  {} ({}): only to {}",
                limit.key,
                limit.environment,
                limit.hosts.join(", ")
            );
        }
    }
    Ok(())
}

fn print_token(token: &TokenView) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let validity = match token.expires_at {
        _ if token.outdated => String::from(
            "from an older version and not used; get a new one, or forget it with logout",
        ),
        _ if token.expired => String::from("expired"),
        None => String::from("no expiry given"),
        Some(at) => format!("expires in {} s", at.saturating_sub(now)),
    };
    let refresh = if token.can_refresh {
        ", can be refreshed"
    } else {
        ""
    };
    println!("  {}: {validity}{refresh}", token.credentials_id);
    if let Some(why) = &token.warning {
        eprintln!("warning: {why}");
    }
}

/// `oauth <collection> [status|login|logout]`.
fn oauth(session: &mut EngineSession, action: &str, o: &Opts) -> Result<(), String> {
    let command = match action {
        "status" => EngineCommand::OAuthStatus,
        "login" => EngineCommand::OAuthLogin {
            relative_path: o
                .positional
                .get(2)
                .map(PathBuf::from)
                .ok_or("login needs <request.bru>")?,
        },
        "logout" => EngineCommand::OAuthLogout {
            id: o.name.clone(),
            settings: None,
        },
        other => {
            return Err(format!(
                "unknown oauth action '{other}' (status, login or logout)"
            ));
        }
    };
    let warned = session.secret_status().warning;
    let out = session.dispatch(command).map_err(|e| e.to_string())?;
    if !warned {
        warn_about_secrets(session);
    }
    if o.json {
        println!("{}", to_json(&out));
        return Ok(());
    }
    match &out {
        CommandOutput::Token(token) => {
            println!("Got a token:");
            print_token(token);
        }
        CommandOutput::Tokens {
            environment,
            tokens,
        } => {
            let environment = environment.as_deref().unwrap_or("no environment");
            println!("OAuth 2 tokens: {} stored for {environment}", tokens.len());
            tokens.iter().for_each(print_token);
        }
        _ => {}
    }
    Ok(())
}

/// The JSON control channel: one request per line, `{"id": .., "command": "<id>", "args": {..}}`,
/// one answer per line, `{"id": .., "ok": true, "result": ..}` or `{"id": .., "ok": false, "error": ".."}`.
fn control(session: &mut EngineSession) -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Err(e) => json!({"id": null, "ok": false, "error": format!("bad JSON: {e}")}),
            Ok(msg) => {
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                let command = msg.get("command").and_then(Value::as_str).unwrap_or("");
                let args = msg.get("args").cloned().unwrap_or(Value::Null);
                match session.dispatch_json(command, &args) {
                    Ok(result) => json!({"id": id, "ok": true, "result": result}),
                    Err(e) => json!({"id": id, "ok": false, "error": e.to_string()}),
                }
            }
        };
        writeln!(stdout, "{answer}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run_cli() -> Result<bool, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{USAGE}");
        return Ok(true);
    };
    let o = parse_opts(&args[1..])?;
    let pos = |i: usize, what: &str| {
        o.positional
            .get(i)
            .cloned()
            .ok_or_else(|| format!("missing {what}\n\n{USAGE}"))
    };
    let err = |e: EngineError| e.to_string();

    match cmd {
        "commands" => {
            for spec in COMMAND_CATALOG {
                println!("{:<20} {}", spec.id, spec.description);
                for p in spec.params {
                    let req = if p.required { "" } else { "?" };
                    println!("{:<22}{}{req}: {} — {}", "", p.name, p.kind, p.description);
                }
            }
            Ok(true)
        }
        "list" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let out = s.dispatch(EngineCommand::ListRequests).map_err(err)?;
            if o.json {
                println!("{}", to_json(&out));
            } else if let CommandOutput::RequestList { requests } = out {
                for r in requests {
                    println!("{:<7} {:<40} {}", r.method, r.path.display(), r.name);
                }
            }
            Ok(true)
        }
        "run" => {
            let dir = pos(0, "<collection>")?;
            let rel = pos(1, "<request.bru>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            if !o.json {
                s.set_stream_sink(|news| print_news(&news));
            }
            let out = s
                .dispatch(EngineCommand::RunRequest {
                    relative_path: PathBuf::from(rel),
                    draft: None,
                    vars: std::collections::BTreeMap::new(),
                    limits: StreamLimits {
                        time: o.max_time.map(std::time::Duration::from_secs),
                        count: o.max_events.unwrap_or(MAX_STREAM_COUNT),
                        ..StreamLimits::default()
                    },
                })
                .map_err(err)?;
            let CommandOutput::Response(report) = out else {
                return Err(String::from("unexpected output"));
            };
            if o.json {
                println!("{}", to_json(&report));
            } else {
                print_report(&report);
            }
            Ok(report.passed())
        }
        "runner" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let out = s
                .dispatch(EngineCommand::RunCollection {
                    folder: o.folder.clone().map(PathBuf::from),
                    stop_on_failure: o.bail,
                })
                .map_err(err)?;
            let CommandOutput::CollectionRun(report) = out else {
                return Err(String::from("unexpected output"));
            };
            if o.json {
                println!("{}", to_json(&report));
            } else {
                print_runner(&report);
            }
            Ok(report.failed == 0)
        }
        "curl" => {
            let dir = pos(0, "<collection>")?;
            let rel = pos(1, "<request.bru>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            if let CommandOutput::Curl { command } = s
                .dispatch(EngineCommand::ExportCurl {
                    relative_path: PathBuf::from(rel),
                    draft: None,
                })
                .map_err(err)?
            {
                println!("{command}");
            }
            Ok(true)
        }
        "diff" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let out = s
                .dispatch(EngineCommand::DiffCollection {
                    folder: o.folder.clone().map(PathBuf::from),
                })
                .map_err(err)?;
            let CommandOutput::CollectionDiff {
                entries,
                matched,
                changed,
                missing,
            } = &out
            else {
                return Err(String::from("unexpected output"));
            };
            if o.json {
                println!("{}", to_json(&out));
            } else {
                for e in entries {
                    let mark = if e.matches { "✓" } else { "✗" };
                    println!("{mark} {}", e.request.display());
                    if let Some(err) = &e.error {
                        println!("    {err}");
                    }
                    print_changes(&e.changes);
                }
                println!(
                    "\n{matched} match, {changed} changed, {} without a snapshot",
                    missing.len()
                );
            }
            Ok(*changed == 0)
        }
        "check" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let out = s
                .dispatch(EngineCommand::CheckCollection {
                    folder: o.folder.clone().map(PathBuf::from),
                })
                .map_err(err)?;
            let CommandOutput::CollectionCheck(report) = out else {
                return Err(String::from("unexpected output"));
            };
            if let Some(file) = &o.report {
                std::fs::write(file, check::markdown(&report))
                    .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
            }
            if o.json {
                println!("{}", to_json(&report));
            } else {
                println!("{}", check::text(&report));
            }
            Ok(report.failed == 0 && (report.changed == 0 || !o.fail_on_changes))
        }
        "import" => {
            let dir = pos(0, "<collection>")?;
            pos(1, "<file>")?;
            let mut s = session_for(&o, None).map_err(err)?;
            let path = PathBuf::from(&dir);
            if !path.join("bruno.json").exists() {
                s.dispatch(EngineCommand::CreateCollection {
                    path: path.clone(),
                    name: None,
                })
                .map_err(err)?;
            }
            s.dispatch(EngineCommand::OpenCollection { path })
                .map_err(err)?;
            warn_about_secrets(&s);
            let warned = s.secret_status().warning;
            let out = s
                .dispatch(EngineCommand::Import {
                    files: o.positional.iter().skip(1).map(PathBuf::from).collect(),
                    folder: o.folder.clone().map(PathBuf::from).unwrap_or_default(),
                    environment: o.env.clone(),
                    overwrite: o.overwrite,
                })
                .map_err(err)?;
            if o.json {
                println!("{}", to_json(&out));
            } else if let CommandOutput::Imported(r) = out {
                print_import(&r, &dir);
            }
            // The import may have stored the first secret.
            if !warned {
                warn_about_secrets(&s);
            }
            Ok(true)
        }
        "cookies" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let action = o.positional.get(1).map_or("list", String::as_str);
            cookies(&mut s, action, &o)?;
            Ok(true)
        }
        "activity" => {
            activity(&mut session_for(&o, None).map_err(err)?, &o)?;
            Ok(true)
        }
        "secrets" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let action = o.positional.get(1).map_or("status", String::as_str);
            secrets(&mut s, action, &o)?;
            Ok(true)
        }
        "oauth" => {
            let dir = pos(0, "<collection>")?;
            let mut s = session_for(&o, Some(&dir)).map_err(err)?;
            let action = o.positional.get(1).map_or("status", String::as_str);
            oauth(&mut s, action, &o)?;
            Ok(true)
        }
        "exec" => {
            let id = pos(0, "<command.id>")?;
            let args: Value = match o.positional.get(1) {
                Some(text) => {
                    serde_json::from_str(text).map_err(|e| format!("args are not JSON: {e}"))?
                }
                None => Value::Null,
            };
            let mut s = session_for(&o, o.collection.as_deref()).map_err(err)?;
            let warned = s.secret_status().warning;
            let out = s.dispatch_json(&id, &args).map_err(err)?;
            println!("{}", to_json(&out));
            // The command may have stored the first secret.
            if !warned {
                warn_about_secrets(&s);
            }
            Ok(true)
        }
        "control" => {
            let mut s = session_for(&o, o.collection.as_deref()).map_err(err)?;
            if o.agent {
                agent_mode(&mut s, &o);
            }
            control(&mut s)?;
            Ok(true)
        }
        "mcp" => {
            let mut s = session_for(&o, o.collection.as_deref()).map_err(err)?;
            agent_mode(&mut s, &o);
            let stdin = io::stdin();
            let stdout = io::stdout();
            apicraft_mcp::serve_stdio(&mut s, stdin.lock(), stdout.lock())
                .map_err(|e| e.to_string())?;
            Ok(true)
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(true)
        }
        "-V" | "--version" | "version" => {
            println!("apicraft-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(true)
        }
        other => Err(format!("unknown subcommand '{other}'\n\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apicraft_engine::{Keychain, SecretStore};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn given_secrets_can_have_several_lines() -> TestResult {
        let text = "a=1\r\n\n  key <<EOF\n-----BEGIN KEY-----\nab==\n\n  c=d\n-----END KEY-----\nEOF\nb = x<<y \n\
                    empty<<E\nE\n";
        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        assert_eq!(
            given_secrets(text)?,
            [
                pair("a", "1"),
                pair(
                    "key",
                    "-----BEGIN KEY-----\nab==\n\n  c=d\n-----END KEY-----"
                ),
                pair("b", "x<<y"),
                pair("empty", ""),
            ]
        );
        for (bad, line) in [
            ("a=1\nhidden-line", "line 2"),
            ("key<<EOF\nhidden-line", "line 1"),
            ("key<<\nhidden-line", "line 1"),
            ("=hidden-line", "line 1"),
            ("<<EOF\nhidden-line\nEOF", "line 1"),
        ] {
            let error = given_secrets(bad).err().ok_or("no error")?.to_string();
            assert!(error.contains(line), "{error}");
            assert!(!error.contains("hidden-line"), "{error}");
        }
        Ok(())
    }

    /// A keychain in memory that works and holds nothing yet, as after a reset.
    #[derive(Debug, Default)]
    struct Empty(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

    impl Keychain for Empty {
        fn max_len(&self) -> usize {
            1000
        }
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            let entries = self.0.lock().map_err(|e| e.to_string())?;
            Ok(entries.get(name).cloned())
        }
        fn write(&self, name: &str, text: &str) -> Result<(), String> {
            let mut entries = self.0.lock().map_err(|e| e.to_string())?;
            entries.insert(name.to_string(), text.to_string());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), String> {
            self.0.lock().map_err(|e| e.to_string())?.remove(name);
            Ok(())
        }
    }

    #[test]
    fn secrets_the_keychain_lost_can_be_reset() -> TestResult {
        let dir = std::env::temp_dir().join(format!("apicraft_cli_lost_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("bruno.json"), r#"{"name":"C"}"#)?;
        std::fs::write(
            dir.join("s.store.json"),
            r#"{"version":1,"keychain":{"id":"gone","parts":1}}"#,
        )?;
        let mut session = EngineSession::default();
        session.dispatch(EngineCommand::OpenCollection { path: dir.clone() })?;
        session.set_secret_store(SecretStore::at(
            dir.join("s.json"),
            Ok(std::sync::Arc::new(Empty::default())),
        ));
        let status = session.secret_status();
        assert!(status.warning && status.message.contains("secrets <collection> reset"));
        secrets(&mut session, "reset", &Opts::default())?;
        assert_eq!(session.secret_status().store, "empty");
        // There is nothing left to give up.
        assert!(secrets(&mut session, "reset", &Opts::default()).is_err());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
