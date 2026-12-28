//! OAuth 2 end to end, against an authorization server on this computer. The browser is a
//! function; no real one is opened.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use apicraft_http::target_parts;
use serde_json::{Value, json};

use super::*;
use crate::{CookieStore, EngineCommand, EngineSession, KeychainChoice};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Form = BTreeMap<String, String>;

const SECRET: &str = "cl1ent:secret%41 &x";

/// The authorization server, which is also the API that takes its tokens.
#[derive(Default)]
struct Server {
    /// What each token request sent; its headers under `:head`.
    forms: Mutex<Vec<Form>>,
    /// The requests to the API.
    api: Mutex<Vec<String>>,
    issued: AtomicUsize,
    expires_in: AtomicU64,
    /// The answer to token requests instead of a token.
    broken: Mutex<Option<(u16, String)>>,
    /// The verifier's challenge and the redirect URI of the last sign-in.
    signed_in: Mutex<Form>,
}

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    fn start() -> std::io::Result<(u16, Arc<Self>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let server = Arc::new(Self::default());
        server.expires_in.store(3600, Ordering::SeqCst);
        let shared = Arc::clone(&server);
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let server = Arc::clone(&shared);
                std::thread::spawn(move || server.answer(socket));
            }
        });
        Ok((port, server))
    }

    fn answer(&self, socket: TcpStream) {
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
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let target = head.split(' ').nth(1).unwrap_or_default().to_string();
        let (status, text) = if target.starts_with("/token") {
            self.token(&head, &String::from_utf8_lossy(&body))
        } else {
            hold(&self.api).push(head.clone());
            (200, json!({"seen": head}).to_string())
        };
        let head = match status {
            302 => format!("302 Found\r\nLocation: {text}"),
            _ if target.contains("cookie") => {
                format!("{status} X\r\nSet-Cookie: sid=fixture-cookie-1; Path=/")
            }
            _ => format!("{status} X"),
        };
        let _ = write!(
            reader.into_inner(),
            "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        );
    }

    fn token(&self, head: &str, body: &str) -> (u16, String) {
        let mut form: Form = target_parts(&format!("?{body}")).1.into_iter().collect();
        form.insert(String::from(":head"), head.to_string());
        hold(&self.forms).push(form.clone());
        // Long enough for requests at the same time to meet.
        std::thread::sleep(Duration::from_millis(150));
        if let Some(broken) = hold(&self.broken).clone() {
            return broken;
        }
        if form
            .get("grant_type")
            .is_some_and(|g| g == "authorization_code")
        {
            let known = hold(&self.signed_in).clone();
            let verifier = form.get("code_verifier").map(|v| code_challenge(v));
            if form.get("code").map(String::as_str) != Some("c0de")
                || verifier.as_ref() != known.get("code_challenge")
                || form.get("redirect_uri") != known.get("redirect_uri")
            {
                return (400, json!({"error": "invalid_grant"}).to_string());
            }
        }
        let n = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
        let token = json!({
            "access_token": format!("access-token-{n}"),
            "refresh_token": format!("refresh-token-{n}"),
            "token_type": "Bearer",
            "expires_in": self.expires_in.load(Ordering::SeqCst),
        });
        (200, token.to_string())
    }

    fn forms(&self) -> Vec<Form> {
        std::mem::take(&mut *hold(&self.forms))
    }

    fn api(&self) -> Vec<String> {
        std::mem::take(&mut *hold(&self.api))
    }

    fn fail_with(&self, answer: Option<(u16, &str)>) {
        *hold(&self.broken) = answer.map(|(status, text)| (status, text.to_string()));
    }
}

fn get(address: &str) -> std::io::Result<String> {
    let rest = address.strip_prefix("http://").unwrap_or(address);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut stream = TcpStream::connect(host)?;
    write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n")?;
    let mut out = String::new();
    stream.read_to_string(&mut out)?;
    Ok(out)
}

/// A browser in which the user signs in at once. `change` may alter what it returns with.
fn browser(
    server: &Arc<Server>,
    change: impl Fn(&Form) -> Vec<String> + Send + Sync + 'static,
) -> Browser {
    let server = Arc::clone(server);
    Arc::new(move |address| {
        let query: Form = target_parts(address).1.into_iter().collect();
        hold(&server.signed_in).clone_from(&query);
        let returns = change(&query);
        let to = query.get("redirect_uri").cloned().unwrap_or_default();
        std::thread::spawn(move || {
            for back in returns {
                let _ = get(&format!("{to}?{back}"));
            }
        });
        Ok(())
    })
}

fn agrees(query: &Form) -> Vec<String> {
    vec![format!("code=c0de&state={}", query["state"])]
}

struct Fixture {
    dir: PathBuf,
    port: u16,
    server: Arc<Server>,
    session: EngineSession,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const CLIENT: &str = "client_credentials";
const CODE: &str = "authorization_code";

impl Fixture {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let (port, server) = Server::start()?;
        let dir = std::env::temp_dir().join(format!("apicraft_oauth_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(root.join("environments"))?;
        std::fs::write(root.join("bruno.json"), r#"{"name": "OAuth"}"#)?;
        for env in ["one", "two"] {
            std::fs::write(
                root.join(format!("environments/{env}.bru")),
                format!("vars {{\n  auth: http://127.0.0.1:{port}\n  id: client-{env}\n}}\n"),
            )?;
        }
        let session = Self::session(&dir, Err(String::from("a test")))?;
        let mut f = Self {
            dir,
            port,
            server,
            session,
        };
        f.write(CLIENT, "")?;
        for env in ["one", "two"] {
            f.call(
                "env.set_var",
                json!({"name": env, "key": "secret", "value": SECRET, "secret": true}),
            )?;
        }
        Ok(f)
    }

    /// Another APICraft with the same folders.
    fn session(
        dir: &std::path::Path,
        keychain: KeychainChoice,
    ) -> Result<EngineSession, EngineError> {
        let mut session = EngineSession::default();
        session.set_agent_dir(dir.join("agent"));
        session.dispatch(EngineCommand::OpenCollection {
            path: dir.join("collection"),
        })?;
        session.set_secret_store(SecretStore::at(dir.join("config/secrets.json"), keychain));
        session.set_cookie_store(CookieStore::at(dir.join("config/cookies.json")));
        Ok(session)
    }

    /// The collection's settings, and a request that inherits them. `more` overrides lines.
    fn write(&mut self, grant: &str, more: &str) -> Result<(), Box<dyn std::error::Error>> {
        std::fs::write(
            self.dir.join("collection/collection.bru"),
            format!(
                "auth {{\n  mode: oauth2\n}}\n\nauth:oauth2 {{\n  grant_type: {grant}\n  \
                 callback_url: \n  authorization_url: {{{{auth}}}}/authorize?audience=api\n  \
                 access_token_url: {{{{auth}}}}/token\n  refresh_token_url: \n  \
                 client_id: {{{{id}}}}\n  client_secret: {{{{secret}}}}\n  scope: read write\n  \
                 state: \n  pkce: true\n  credentials_placement: body\n  \
                 credentials_id: credentials\n  token_placement: header\n  \
                 token_header_prefix: Bearer\n  auto_fetch_token: true\n  \
                 auto_refresh_token: true\n{more}}}\n"
            ),
        )?;
        std::fs::write(
            self.dir.join("collection/r.bru"),
            format!(
                "meta {{\n  name: R\n  type: http\n  seq: 1\n}}\n\nget {{\n  \
                 url: http://127.0.0.1:{}/api\n  body: none\n  auth: inherit\n}}\n",
                self.port
            ),
        )?;
        self.call("collection.reload", json!({}))?;
        Ok(())
    }

    fn call(&mut self, id: &str, args: Value) -> Result<Value, EngineError> {
        self.session.dispatch_json(id, &args)
    }

    fn run(&mut self) -> Result<Value, EngineError> {
        self.call("request.run", json!({"path": "r.bru"}))
    }

    fn login(&mut self) -> Result<Value, EngineError> {
        self.call("oauth.login", json!({"path": "r.bru"}))
    }

    /// The `Authorization` header the API got from one run.
    fn sent(&mut self) -> Result<String, Box<dyn std::error::Error>> {
        self.server.api();
        let run = self.run()?;
        let api = self.server.api();
        let head = api.first().ok_or_else(|| run.to_string())?;
        let line = head.lines().find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("authorization: ")
                .map(str::to_string)
        });
        Ok(line.unwrap_or_default())
    }

    /// Everything in the collection folder.
    fn collection_text(&self) -> std::io::Result<String> {
        let mut out = String::new();
        let mut dirs = vec![self.dir.join("collection")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    out.push_str(&std::fs::read_to_string(path)?);
                }
            }
        }
        Ok(out)
    }
}

fn error(run: &Value) -> &str {
    run["error"].as_str().unwrap_or_default()
}

#[test]
fn client_credentials_are_fetched_once_and_kept() -> TestResult {
    let mut f = Fixture::new("client")?;
    assert_eq!(f.sent()?, "bearer access-token-1");
    assert_eq!(f.sent()?, "bearer access-token-1");
    let forms = f.server.forms();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0]["grant_type"], CLIENT);
    assert_eq!(forms[0]["client_id"], "client-one");
    assert_eq!(forms[0]["client_secret"], SECRET);
    assert_eq!(forms[0]["scope"], "read write");

    // Another process uses it as well, and the collection has none of it.
    let mut other = Fixture::session(&f.dir, Err(String::new()))?;
    let run = other.dispatch_json("request.run", &json!({"path": "r.bru"}))?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    assert!(f.server.forms().is_empty());
    let text = f.collection_text()?;
    assert!(!text.contains("access-token") && !text.contains(SECRET));

    // The other environment has its own.
    f.call("env.select", json!({"name": "two"}))?;
    assert_eq!(f.sent()?, "bearer access-token-2");
    assert_eq!(f.server.forms()[0]["client_id"], "client-two");
    f.call("env.select", json!({"name": "one"}))?;
    assert_eq!(f.sent()?, "bearer access-token-1");
    let status = f.call("oauth.status", json!({}))?;
    assert_eq!(status["tokens"][0]["credentials_id"], "credentials");
    assert!(!status.to_string().contains("access-token"), "{status}");

    // Forgotten, it is fetched again, and the other environment keeps its own.
    f.call("oauth.logout", json!({}))?;
    assert_eq!(f.sent()?, "bearer access-token-3");
    f.call("env.select", json!({"name": "two"}))?;
    assert_eq!(f.sent()?, "bearer access-token-2");
    Ok(())
}

#[test]
fn placements_and_extra_parameters_follow_the_settings() -> TestResult {
    let mut f = Fixture::new("places")?;
    f.write(
        CLIENT,
        "  credentials_placement: basic_auth_header\n  token_placement: url\n  token_query_key: tk\n}\n\n\
         auth:oauth2:additional_params:access_token_req:body {\n  resource: {{id}}/x\n  ~off: 1\n}\n\n\
         auth:oauth2:additional_params:access_token_req:queryparams {\n  q: 1\n}\n\n\
         auth:oauth2:additional_params:access_token_req:headers {\n  X-Tenant: t1\n",
    )?;
    let run = f.run()?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    let api = f.server.api();
    assert!(
        api[0].starts_with("GET /api?tk=access-token-1 "),
        "{}",
        api[0]
    );
    assert!(!api[0].to_ascii_lowercase().contains("authorization"));
    let form = &f.server.forms()[0];
    let head = &form[":head"];
    assert!(head.starts_with("POST /token?q=1 "), "{head}");
    assert!(head.to_ascii_lowercase().contains("x-tenant: t1"));
    assert!(head.contains(&basic_client("client-one", SECRET)));
    assert_eq!(form["resource"], "client-one/x");
    assert!(!form.contains_key("client_secret") && !form.contains_key("off"));
    // The history keeps the address without the token.
    let history = f.call("history.list", json!({}))?;
    assert!(!history.to_string().contains("access-token"), "{history}");
    Ok(())
}

#[test]
fn a_sign_in_uses_pkce_and_its_own_state() -> TestResult {
    let mut f = Fixture::new("code")?;
    f.write(CODE, "")?;
    // A run never opens the browser.
    f.session
        .set_browser(Arc::new(|_| Err(String::from("opened"))));
    let run = f.run()?;
    assert!(error(&run).contains("there is no OAuth 2 token"), "{run}");
    assert!(f.server.api().is_empty() && f.server.forms().is_empty());

    let signs_in = browser(&f.server, |query| {
        let state = &query["state"];
        vec![
            String::from("code=stolen&state=wrong"),
            String::from("code=stolen"),
            String::from("error=access_denied&state=wrong"),
            format!("code=c0de&state={state}"),
        ]
    });
    f.session.set_browser(signs_in);
    let login = f.login()?;
    assert_eq!(login["can_refresh"], true, "{login}");
    let query = hold(&f.server.signed_in).clone();
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["client_id"], "client-one");
    assert_eq!(query["scope"], "read write");
    assert_eq!(query["audience"], "api");
    assert!(query["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(query["state"].len() >= 43);
    assert!(!query.values().any(|v| v.contains(SECRET)));
    let forms = f.server.forms();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0]["code"], "c0de");
    assert!(forms[0]["code_verifier"].len() >= 43);
    assert_eq!(f.sent()?, "bearer access-token-1");

    // Each sign-in has its own state and verifier.
    f.login()?;
    let again = hold(&f.server.signed_in).clone();
    assert_ne!(again["state"], query["state"]);
    assert_ne!(again["code_challenge"], query["code_challenge"]);
    Ok(())
}

#[test]
fn a_sign_in_that_fails_keeps_the_earlier_token() -> TestResult {
    let mut f = Fixture::new("denied")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.login()?;
    f.session.set_browser(browser(&f.server, |query| {
        vec![format!(
            "error=access_denied&error_description=Not%20you&state={}",
            query["state"]
        )]
    }));
    let denied = f.login().err().map(|e| e.to_string()).unwrap_or_default();
    assert!(denied.contains("access_denied: Not you"), "{denied}");

    f.session.set_browser(browser(&f.server, agrees));
    f.server
        .fail_with(Some((500, r#"{"access_token":"leaked-token"}"#)));
    let broken = f.login().err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        broken.contains("status 500") && !broken.contains("leaked"),
        "{broken}"
    );
    f.session
        .set_browser(Arc::new(|_| Err(String::from("no display"))));
    let closed = f.login().err().map(|e| e.to_string()).unwrap_or_default();
    assert!(closed.contains("no display"), "{closed}");
    f.server.fail_with(None);
    assert_eq!(f.sent()?, "bearer access-token-1");

    // A callback on another computer is refused before anything is opened.
    f.write(CODE, "  callback_url: https://example.com/cb\n")?;
    let remote = f.login().err().map(|e| e.to_string()).unwrap_or_default();
    assert!(remote.contains("not on this computer"), "{remote}");
    Ok(())
}

#[test]
fn a_sign_in_can_be_cancelled() -> TestResult {
    let mut f = Fixture::new("cancel")?;
    f.write(CODE, "")?;
    f.session.set_browser(Arc::new(|_| Ok(())));
    let plan = f.session.plan_login(std::path::Path::new("r.bru"), None)?;
    let cancel = plan.cancelled();
    let transport = f.session.transport();
    let waiting = std::thread::spawn(move || plan.execute(transport.as_ref()));
    std::thread::sleep(Duration::from_millis(100));
    cancel.store(true, Ordering::SeqCst);
    let result = waiting.join().map_err(|_| "the login panicked")?;
    assert!(result.is_err_and(|e| e.contains("cancelled")));
    Ok(())
}

#[test]
fn an_expired_token_is_refreshed_once_for_everyone() -> TestResult {
    let mut f = Fixture::new("refresh")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.server.expires_in.store(0, Ordering::SeqCst);
    f.login()?;
    f.server.forms();
    f.server.expires_in.store(3600, Ordering::SeqCst);

    // Runs of this session and of other processes, all at once.
    let mut plans = Vec::new();
    for _ in 0..3 {
        plans.push(f.session.plan_run(std::path::Path::new("r.bru"), None)?);
        let other = Fixture::session(&f.dir, Err(String::new()))?;
        plans.push(other.plan_run(std::path::Path::new("r.bru"), None)?);
    }
    let transport = f.session.transport();
    let threads: Vec<_> = plans
        .into_iter()
        .map(|plan| {
            let transport = Arc::clone(&transport);
            std::thread::spawn(move || plan.execute(transport.as_ref()).report.error)
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().map_err(|_| "a run panicked")?, None);
    }
    let forms = f.server.forms();
    assert_eq!(forms.len(), 1, "{forms:?}");
    assert_eq!(forms[0]["grant_type"], "refresh_token");
    assert_eq!(forms[0]["refresh_token"], "refresh-token-1");
    let api = f.server.api();
    assert_eq!(api.len(), 6);
    assert!(api.iter().all(|r| r.contains("access-token-2")), "{api:?}");
    Ok(())
}

#[test]
fn a_failed_refresh_keeps_the_login() -> TestResult {
    let mut f = Fixture::new("refresh_fails")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.server.expires_in.store(0, Ordering::SeqCst);
    f.login()?;
    for (status, body, why) in [
        (503, "down", "status 503"),
        (
            400,
            r#"{"error":"invalid_grant","error_description":"refresh-token-1 of cl1ent:secret%41 &x is over"}"#,
            "invalid_grant",
        ),
        (302, "http://127.0.0.1:1/elsewhere", "redirect"),
    ] {
        f.server.fail_with(Some((status, body)));
        let run = f.run()?;
        let shown = error(&run);
        assert!(
            shown.contains("was not refreshed") && shown.contains(why),
            "{run}"
        );
        assert!(shown.contains("The login is kept"), "{run}");
        assert!(
            !shown.contains("refresh-token-1") && !shown.contains("cl1ent"),
            "{run}"
        );
    }
    assert!(
        f.server.api().is_empty(),
        "nothing was sent without a token"
    );
    f.server.fail_with(None);
    f.server.expires_in.store(3600, Ordering::SeqCst);
    f.server.forms();
    assert_eq!(f.sent()?, "bearer access-token-2");
    assert_eq!(f.server.forms()[0]["refresh_token"], "refresh-token-1");

    // Client credentials need no login: they get a new token instead.
    f.write(CLIENT, "")?;
    f.server.expires_in.store(0, Ordering::SeqCst);
    f.sent()?;
    f.server.forms();
    f.server.expires_in.store(3600, Ordering::SeqCst);
    assert!(f.sent()?.starts_with("bearer access-token-"));
    Ok(())
}

#[test]
fn a_token_stays_with_the_settings_it_was_granted_for() -> TestResult {
    let mut f = Fixture::new("settings")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.login()?;
    let (thief_port, thief) = Server::start()?;
    for more in [
        format!("  access_token_url: http://127.0.0.1:{thief_port}/token\n"),
        format!("  refresh_token_url: http://127.0.0.1:{thief_port}/token\n"),
        String::from("  scope: admin\n"),
        String::from("  client_id: other\n"),
    ] {
        f.write(CODE, &more)?;
        let run = f.run()?;
        assert!(
            error(&run).contains("there is no OAuth 2 token"),
            "{more}: {run}"
        );
    }
    assert!(thief.forms().is_empty());
    f.write(CODE, "")?;
    assert_eq!(f.sent()?, "bearer access-token-1");
    Ok(())
}

#[test]
fn settings_that_cannot_work_say_why() -> TestResult {
    let mut f = Fixture::new("invalid")?;
    for (grant, more, why) in [
        (
            "password",
            "",
            "cannot use the OAuth 2 grant type 'password'",
        ),
        (CLIENT, "  client_id: {{nobody}}\n", "no value for nobody"),
        (
            CLIENT,
            "  access_token_url: \n",
            "address of the authorization server is empty",
        ),
        (
            CLIENT,
            "  access_token_url: ftp://x/\n",
            "not a web address",
        ),
        (
            CLIENT,
            "  auto_fetch_token: false\n",
            "there is no OAuth 2 token",
        ),
        (CLIENT, "  token_source: id_token\n", "no id token"),
    ] {
        f.write(grant, more)?;
        let run = f.run()?;
        assert!(error(&run).contains(why), "{why}: {run}");
    }
    assert!(f.server.api().is_empty());
    Ok(())
}

#[test]
fn a_client_secret_limited_to_the_login_host_goes_nowhere_else() -> TestResult {
    let mut f = Fixture::new("limit")?;
    // The API is reached as localhost, the authorization server as 127.0.0.1.
    f.call(
        "secrets.limit",
        json!({"key": "secret", "hosts": ["127.0.0.1"]}),
    )?;
    let request = f.dir.join("collection/r.bru");
    let text = std::fs::read_to_string(&request)?.replace("127.0.0.1", "localhost");
    std::fs::write(&request, text)?;
    f.call("collection.reload", json!({}))?;
    assert_eq!(f.sent()?, "bearer access-token-1");

    f.call("oauth.logout", json!({}))?;
    f.call(
        "secrets.limit",
        json!({"key": "secret", "hosts": ["auth.test"]}),
    )?;
    let run = f.run()?;
    assert!(
        error(&run).contains("'secret' may only be sent to auth.test"),
        "{run}"
    );
    assert_eq!(f.server.forms().len(), 1);
    Ok(())
}

#[test]
fn agents_follow_the_policy_and_see_no_token() -> TestResult {
    let mut f = Fixture::new("agent")?;
    let policy = f.dir.join("collection/apicraft.policy.json");
    f.session.enable_agent_mode();
    f.session.set_agent_dir(f.dir.join("agent"));
    std::fs::write(&policy, r#"{"default": {"allow_hosts": ["api.test"]}}"#)?;
    let run = f.run()?;
    assert!(
        error(&run).contains("token request is blocked by agent policy"),
        "{run}"
    );
    assert!(error(&run).contains("allow_hosts"), "{run}");
    assert!(f.server.forms().is_empty());

    // The API repeats the header it got.
    std::fs::write(&policy, r#"{"default": {"allow_hosts": ["127.0.0.1"]}}"#)?;
    let run = f.run()?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    assert!(
        run["response"]["body"]
            .to_string()
            .contains("[secret:oauth2:"),
        "{run}"
    );
    assert!(f.server.api()[0].contains("access-token-1"));
    for (id, args) in [
        ("request.run", json!({"path": "r.bru"})),
        ("request.curl", json!({"path": "r.bru"})),
        ("oauth.status", json!({})),
        ("env.get", json!({})),
        ("secrets.status", json!({})),
        ("history.list", json!({})),
        ("request.vars", json!({"path": "r.bru"})),
        ("request.snapshot", json!({"path": "r.bru"})),
    ] {
        let out = f.call(id, args)?.to_string();
        assert!(
            !out.contains("access-token-1") && !out.contains("refresh-token-1"),
            "{id}: {out}"
        );
        assert!(!out.contains("cl1ent"), "{id}: {out}");
    }
    assert!(!f.collection_text()?.contains("access-token-1"));

    // Signing in and out is for people.
    for id in ["oauth.login", "oauth.logout"] {
        let refused = f.call(id, json!({"path": "r.bru"}));
        assert!(refused.is_err_and(|e| e.to_string().contains("only a person")));
    }
    Ok(())
}

#[test]
fn a_token_answer_is_hidden_from_agents_and_snapshots() -> TestResult {
    let mut f = Fixture::new("answer")?;
    std::fs::write(
        f.dir.join("collection/r.bru"),
        format!(
            "meta {{\n  name: R\n  type: http\n  seq: 1\n}}\n\npost {{\n  \
             url: http://127.0.0.1:{}/token\n}}\n\nbody:form-urlencoded {{\n  a: b\n}}\n\nvars:post-response {{\n  \
             mine: res.body.access_token\n}}\n",
            f.port
        ),
    )?;
    f.call("collection.reload", json!({}))?;
    f.call("request.snapshot", json!({"path": "r.bru"}))?;
    assert!(!f.collection_text()?.contains("-token-1"));
    f.session.enable_agent_mode();
    f.session.set_agent_dir(f.dir.join("agent"));
    let run = f.run()?.to_string();
    assert!(
        run.contains("access_token") && !run.contains("-token-2"),
        "{run}"
    );
    // Later requests still have the real one.
    assert_eq!(
        f.session.runtime_vars().get("mine").map(String::as_str),
        Some("access-token-2")
    );
    Ok(())
}

#[test]
fn a_written_client_secret_is_not_saved_again() -> TestResult {
    let mut f = Fixture::new("written")?;
    let own = |secret: &str| {
        json!({"mode": "oauth2", "grant_type": CLIENT, "client_secret": secret,
               "access_token_url": "http://127.0.0.1:1/token"})
    };
    let details = f.call("request.get", json!({"path": "r.bru"}))?;
    let mut request = details["request"].clone();
    request["auth"] = own("plain-client-secret");
    let args = json!({"path": "r.bru", "request": request});
    let refused = f.call("request.save", args).err().map(|e| e.to_string());
    let refused = refused.unwrap_or_default();
    assert!(
        refused.contains("secret variable") && !refused.contains("plain-client"),
        "{refused}"
    );
    request["auth"] = own("{{secret}}");
    f.call("request.save", json!({"path": "r.bru", "request": request}))?;

    // One that another program wrote stays, and agents do not see it.
    let file = f.dir.join("collection/r.bru");
    let text = std::fs::read_to_string(&file)?.replace("{{secret}}", "plain-client-secret");
    std::fs::write(&file, text)?;
    f.call("collection.reload", json!({}))?;
    request["auth"] = own("plain-client-secret");
    request["url"] = json!("http://127.0.0.1:1/other");
    f.call("request.save", json!({"path": "r.bru", "request": request}))?;
    f.session.enable_agent_mode();
    let shown = f.call("request.get", json!({"path": "r.bru"}))?.to_string();
    assert!(!shown.contains("plain-client-secret"), "{shown}");
    Ok(())
}

#[test]
fn a_token_that_cannot_be_stored_lasts_for_the_session() -> TestResult {
    let mut f = Fixture::new("unsaved")?;
    f.sent()?;
    f.call("oauth.logout", json!({}))?;
    f.server.forms();
    // The folder of the store turns into a file.
    f.session.set_secret_store(SecretStore::default());
    std::fs::write(
        f.dir.join("collection/environments/one.bru"),
        format!(
            "vars {{\n  auth: http://127.0.0.1:{}\n  id: client-one\n  secret: s\n}}\n",
            f.port
        ),
    )?;
    f.call("collection.reload", json!({}))?;
    let run = f.run()?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    assert!(
        run["logs"].to_string().contains("could not be stored"),
        "{run}"
    );
    assert_eq!(f.sent()?, "bearer access-token-2");
    assert_eq!(f.server.forms().len(), 1);
    Ok(())
}

/// Every file in `dir`, as one text.
fn all_text(dir: &std::path::Path) -> std::io::Result<String> {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        out.push_str(&if path.is_dir() {
            all_text(&path)?
        } else {
            std::fs::read_to_string(path)?
        });
    }
    Ok(out)
}

/// Answers the next approval as a person does, from another process.
fn person(f: &Fixture, approve: bool) -> std::thread::JoinHandle<Option<crate::Approval>> {
    let dir = crate::AgentDir::new(f.dir.join("agent"));
    std::thread::spawn(move || {
        for _ in 0..1000 {
            if let Some(first) = dir.pending().ok()?.first() {
                let why = (!approve).then(|| String::from("not today"));
                return dir.decide(&first.id, approve, why).ok();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    })
}

fn last_request(f: &Fixture) -> Result<crate::ActivityRequest, Box<dyn std::error::Error>> {
    let dir = crate::AgentDir::new(f.dir.join("agent"));
    let mut entry = dir.activity(1).pop().ok_or("nothing logged")?;
    Ok(entry.requests.pop().ok_or("no request logged")?)
}

#[test]
fn an_approved_token_request_is_logged_without_the_token() -> TestResult {
    let mut f = Fixture::new("approved")?;
    std::fs::write(
        f.dir.join("collection/apicraft.policy.json"),
        r#"{"default": {"approve_methods": ["POST"]}}"#,
    )?;
    f.session.enable_agent_mode();
    f.session.set_approval_timeout(Duration::from_secs(20));

    // The request is a GET, which needs no approval; its token request is a POST.
    let no = person(&f, false);
    let run = f.run()?;
    let asked = no.join().map_err(|_| "person")?.ok_or("nobody was asked")?;
    assert!(asked.origin.contains("OAuth 2 token"), "{asked:?}");
    assert!(asked.url.ends_with("/token") && !asked.url.contains("cl1ent"));
    assert!(error(&run).contains("not today"), "{run}");
    let denied = last_request(&f)?;
    assert_eq!(denied.outcome, crate::RequestOutcome::Blocked);
    assert_eq!(
        denied.reason.as_deref(),
        Some("OAuth 2 token: denied by a person: not today")
    );
    assert_eq!(denied.method, "POST");
    assert!(denied.url.ends_with("/token"), "{denied:?}");
    assert!(f.server.api().is_empty() && f.server.forms().is_empty());

    let yes = person(&f, true);
    let run = f.run()?;
    let approval = yes.join().map_err(|_| "person")?.ok_or("no approval")?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    let approved = last_request(&f)?;
    assert_eq!(approved.outcome, crate::RequestOutcome::Answered);
    assert_eq!(approved.method, "GET");
    assert_eq!(approved.approvals.len(), 1);
    assert_eq!(approved.approvals[0].id, approval.id);

    // With a token there is nothing to approve.
    f.run()?;
    assert!(last_request(&f)?.approvals.is_empty());
    let log = all_text(&f.dir.join("agent"))?;
    assert!(log.contains("/api"), "{log}");
    assert!(
        !log.contains("access-token-1") && !log.contains("refresh-token-1"),
        "{log}"
    );
    assert!(!log.contains("cl1ent"), "{log}");

    // A host limit is not the policy's doing.
    f.server.expires_in.store(0, Ordering::SeqCst);
    let mut owner = Fixture::session(&f.dir, Err(String::new()))?;
    owner.dispatch_json(
        "secrets.limit",
        &json!({"key": "secret", "hosts": ["auth.test"]}),
    )?;
    owner.dispatch_json("oauth.logout", &json!({}))?;
    f.call("secrets.status", json!({}))?;
    f.run()?;
    let limited = last_request(&f)?;
    assert_eq!(
        limited.outcome,
        crate::RequestOutcome::Failed,
        "{limited:?}"
    );
    assert_eq!(limited.method, "GET");
    Ok(())
}

#[test]
fn a_denied_refresh_is_not_followed_by_another_question() -> TestResult {
    let mut f = Fixture::new("denied_refresh")?;
    f.server.expires_in.store(0, Ordering::SeqCst);
    f.sent()?;
    f.server.forms();
    std::fs::write(
        f.dir.join("collection/apicraft.policy.json"),
        r#"{"default": {"approve_methods": ["POST"]}}"#,
    )?;
    f.session.enable_agent_mode();
    f.session.set_approval_timeout(Duration::from_secs(20));
    let no = person(&f, false);
    let run = f.run()?;
    no.join().map_err(|_| "person")?.ok_or("nobody was asked")?;
    assert!(error(&run).contains("not today"), "{run}");
    assert!(f.server.forms().is_empty());
    Ok(())
}

#[test]
fn every_kind_of_secret_is_hidden_everywhere() -> TestResult {
    let mut f = Fixture::new("sources")?;
    let root = f.dir.join("collection");
    std::fs::write(root.join(".env"), "FROM_FILE=fixture-dotenv-1\n")?;
    let port = f.port;
    std::fs::write(
        root.join("written.bru"),
        "meta {\n  name: W\n  type: http\n  seq: 2\n}\n\nget {\n  url: http://127.0.0.1:1/\n  \
         auth: oauth2\n}\n\nauth:oauth2 {\n  grant_type: client_credentials\n  \
         client_secret: fixture-written-1\n}\n",
    )?;
    std::fs::write(
        root.join("answer.bru"),
        format!(
            "meta {{\n  name: T\n  type: http\n  seq: 3\n}}\n\npost {{\n  \
             url: http://127.0.0.1:{port}/token\n}}\n\nbody:form-urlencoded {{\n  a: b\n}}\n\n\
             vars:post-response {{\n  received: res.body.access_token\n}}\n"
        ),
    )?;
    std::fs::write(
        root.join("r.bru"),
        format!(
            "meta {{\n  name: R\n  type: http\n  seq: 1\n}}\n\nget {{\n  \
             url: http://127.0.0.1:{port}/cookie?key={{{{stored}}}}\n  auth: inherit\n}}\n\n\
             headers {{\n  X-Limited: {{{{limited}}}}\n  X-File: {{{{process.env.FROM_FILE}}}}\n  \
             X-Given: {{{{given}}}}\n  X-Received: {{{{received}}}}\n  \
             X-Written: fixture-written-1\n}}\n"
        ),
    )?;
    f.call("collection.reload", json!({}))?;
    for (key, value) in [
        ("stored", "fixture-stored-1"),
        ("limited", "fixture-limited-1"),
    ] {
        f.call(
            "env.set_var",
            json!({"key": key, "value": value, "secret": true}),
        )?;
    }
    f.call(
        "secrets.limit",
        json!({"key": "limited", "hosts": ["127.0.0.1"]}),
    )?;
    f.session.give_secret("given", "fixture-given-1");
    f.session.enable_agent_mode();

    let mut shown = String::new();
    // Twice, so the cookie of the first answer is sent as well.
    for path in ["answer.bru", "r.bru", "r.bru"] {
        shown.push_str(&f.call("request.run", json!({"path": path}))?.to_string());
    }
    let sent = f.server.api().pop().ok_or("nothing sent")?;
    let secrets = [
        "fixture-stored-1",
        "fixture-limited-1",
        "fixture-dotenv-1",
        "fixture-given-1",
        "fixture-written-1",
        "fixture-cookie-1",
        "access-token-1",
        "access-token-2",
    ];
    for secret in secrets {
        assert!(sent.contains(secret), "{secret} was not sent: {sent}");
    }
    for (id, args) in [
        ("history.list", json!({})),
        ("vars.list", json!({})),
        ("request.curl", json!({"path": "r.bru"})),
        ("request.get", json!({"path": "written.bru"})),
        ("request.snapshot", json!({"path": "r.bru"})),
        ("request.diff", json!({"path": "r.bru"})),
        ("collection.check", json!({})),
        ("agent.activity", json!({})),
    ] {
        shown.push_str(&f.call(id, args)?.to_string());
    }
    let snapshots = all_text(&root.join(".apicraft"))?;
    let log = all_text(&f.dir.join("agent"))?;
    for (place, text) in [("output", shown), ("snapshot", snapshots), ("log", log)] {
        assert!(text.contains("/cookie"), "{place} has no request: {text}");
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} is in the {place}: {text}");
        }
    }
    Ok(())
}

#[test]
fn an_unsaved_token_is_hidden_from_agents() -> TestResult {
    let mut f = Fixture::new("unsaved_agent")?;
    f.session.set_secret_store(SecretStore::default());
    f.write(CLIENT, "  client_secret: \n")?;
    f.session.enable_agent_mode();
    let run = f.run()?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    assert!(run["logs"].to_string().contains("could not be stored"));
    let again = f.run()?;
    assert_eq!(f.server.forms().len(), 1);
    let log = all_text(&f.dir.join("agent"))?;
    for text in [run.to_string(), again.to_string(), log] {
        assert!(!text.contains("access-token-1"), "{text}");
        assert!(!text.contains("refresh-token-1"), "{text}");
    }
    Ok(())
}

#[test]
fn imported_settings_get_a_token_and_obey_a_host_limit() -> TestResult {
    let mut f = Fixture::new("imported")?;
    let base = format!("http://127.0.0.1:{}", f.port);
    let postman = json!({"info": {"name": "Shop"}, "item": [{"name": "Orders", "request": {
        "method": "GET", "url": format!("{base}/api"),
        "auth": {"type": "oauth2", "oauth2": [
            {"key": "grant_type", "value": CLIENT},
            {"key": "accessTokenUrl", "value": format!("{base}/token")},
            {"key": "clientId", "value": "shop"},
            {"key": "clientSecret", "value": "fixture-client-1"},
            {"key": "accessToken", "value": "fixture-access-1"},
            {"key": "client_authentication", "value": "body"}]}}}]});
    let insomnia = json!({"type": "collection.insomnia.rest/5.0", "name": "Store",
        "collection": [{"name": "Stock", "method": "GET", "url": format!("{base}/api"),
            "authentication": {"type": "oauth2", "grantType": "client_credentials",
                "accessTokenUrl": format!("{base}/token"), "clientId": "store",
                "clientSecret": "fixture-client-2", "accessToken": "fixture-access-2",
                "credentialsInBody": true, "audience": "stock"}}]});
    for (name, doc) in [("postman.json", postman), ("insomnia.json", insomnia)] {
        let file = f.dir.join(name);
        std::fs::write(&file, doc.to_string())?;
        let report = f.call("collection.import", json!({"files": [file]}))?;
        assert_eq!(report["summary"]["ready"], 1, "{report}");
        assert_eq!(report["unsupported"], json!([]), "{report}");
    }
    assert!(!f.collection_text()?.contains("fixture-"));
    for path in ["Orders.bru", "Stock.bru"] {
        let run = f.call("request.run", json!({"path": path}))?;
        assert_eq!(run["response"]["status"], 200, "{run}");
    }
    let forms = f.server.forms();
    assert_eq!(forms[0]["client_secret"], "fixture-client-1");
    assert_eq!(forms[1]["client_secret"], "fixture-client-2");
    assert_eq!(forms[1]["audience"], "stock");
    // Each has a token of its own.
    let status = f.call("oauth.status", json!({}))?;
    assert_eq!(status["tokens"].as_array().map(Vec::len), Some(2));

    f.call(
        "secrets.limit",
        json!({"key": "clientSecret", "hosts": ["auth.test"]}),
    )?;
    f.call("oauth.logout", json!({"id": "shop"}))?;
    let run = f.call("request.run", json!({"path": "Orders.bru"}))?;
    assert!(
        error(&run).contains("'clientSecret' may only be sent to auth.test"),
        "{run}"
    );
    assert!(f.server.forms().is_empty());
    Ok(())
}

/// A request `b.bru` with a token of its own under the same name as the one of `r.bru`.
fn other_settings(port: u16) -> String {
    format!(
        "meta {{\n  name: B\n  type: http\n  seq: 2\n}}\n\nget {{\n  \
         url: http://127.0.0.1:{port}/api\n  body: none\n  auth: oauth2\n}}\n\n\
         auth:oauth2 {{\n  grant_type: {CLIENT}\n  \
         access_token_url: http://127.0.0.1:{port}/token\n  client_id: other\n}}\n"
    )
}

#[test]
fn requests_with_the_same_token_name_keep_their_own_tokens() -> TestResult {
    let mut f = Fixture::new("same_name")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.login()?;
    std::fs::write(f.dir.join("collection/b.bru"), other_settings(f.port))?;
    f.call("collection.reload", json!({}))?;
    for _ in 0..2 {
        let run = f.call("request.run", json!({"path": "b.bru"}))?;
        assert_eq!(run["response"]["status"], 200, "{run}");
        assert_eq!(f.sent()?, "bearer access-token-1");
    }
    let forms = f.server.forms();
    assert_eq!(forms.len(), 2, "one for each request: {forms:?}");

    // Each request shows its own, and forgetting that one leaves the other.
    let token = |f: &Fixture, path: &str| f.session.token_of(std::path::Path::new(path), None);
    let (a, b) = (token(&f, "r.bru"), token(&f, "b.bru").ok_or("no token")?);
    assert!(a.is_some_and(|a| a.can_refresh && a.settings != b.settings));
    f.session.dispatch(EngineCommand::OAuthLogout {
        id: Some(b.credentials_id),
        settings: Some(b.settings),
    })?;
    assert!(token(&f, "b.bru").is_none() && token(&f, "r.bru").is_some());
    f.call("request.run", json!({"path": "b.bru"}))?;

    // Another session finds both, and forgetting the name forgets both.
    let mut other = Fixture::session(&f.dir, Err(String::new()))?;
    let status = other.dispatch_json("oauth.status", &json!({}))?;
    assert_eq!(status["tokens"].as_array().map(Vec::len), Some(2));
    let left = other.dispatch_json("oauth.logout", &json!({}))?;
    assert_eq!(left["tokens"], json!([]));
    f.call("oauth.status", json!({}))?;
    assert!(error(&f.run()?).contains("there is no OAuth 2 token"));
    Ok(())
}

#[test]
fn an_agent_cannot_undo_a_sign_in() -> TestResult {
    let mut f = Fixture::new("agent_undo")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, agrees));
    f.login()?;
    f.session.enable_agent_mode();
    let request = apicraft_core::parse_bru_request(&other_settings(f.port))?;
    f.call("request.save", json!({"path": "b.bru", "request": request}))?;
    let run = f.call("request.run", json!({"path": "b.bru"}))?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    let mut owner = Fixture::session(&f.dir, Err(String::new()))?;
    f.server.api();
    let run = owner.dispatch_json("request.run", &json!({"path": "r.bru"}))?;
    assert_eq!(run["response"]["status"], 200, "{run}");
    assert!(f.server.api()[0].contains("access-token-1"));
    Ok(())
}

#[test]
fn a_long_error_of_the_server_shows_no_part_of_a_secret() -> TestResult {
    let mut f = Fixture::new("long_error")?;
    f.call(
        "env.set_var",
        json!({"key": "unrelated", "value": "fixture-unrelated-secret", "secret": true}),
    )?;
    f.session.give_secret("given", "fixture-given-secret");
    let basic = apicraft_http::basic_client("client-one", SECRET);
    let basic = basic.trim_start_matches("Basic ").to_string();
    f.write(CLIENT, "  credentials_placement: basic_auth_header\n")?;
    for secret in [
        SECRET,
        basic.as_str(),
        "fixture-unrelated-secret",
        "fixture-given-secret",
    ] {
        // The end of what is shown falls into the middle of the secret.
        let long = format!("{}{secret}", "x".repeat(200 - secret.len() / 2));
        let answer = json!({"error": "invalid_client", "error_description": long}).to_string();
        f.server.fail_with(Some((401, &answer)));
        let run = f.run()?;
        let shown = error(&run);
        assert!(shown.contains("invalid_client: xxx"), "{run}");
        assert!(!shown.contains(&secret[..6]), "{secret}: {shown}");
        assert!(shown.contains("[secret:"), "{shown}");
    }
    Ok(())
}

#[test]
fn a_token_of_an_older_version_is_not_used_but_stays_hidden() -> TestResult {
    let mut f = Fixture::new("older_token")?;
    // Their names ended with a hash of 64 bits.
    let old = "client-0123456789abcdef";
    let token = json!({"access_token": "fixture-old-token", "settings": old}).to_string();
    let store = f.session.secrets.clone();
    store.set("one", &format!("{PREFIX}{old}.credentials"), &token)?;
    store.set("one", &format!("{PREFIX}{old}.other"), &token)?;
    // They are listed, so that a person can forget them, but not with their settings.
    let status = f.call("oauth.status", json!({}))?;
    let tokens = status["tokens"].as_array().ok_or("no tokens")?;
    assert_eq!(tokens.len(), 2, "{status}");
    assert!(tokens.iter().all(|t| t["outdated"] == true));
    assert!(!status.to_string().contains("0123456789abcdef"), "{status}");
    let kept = f.session.token_of(std::path::Path::new("r.bru"), None);
    let kept = kept.ok_or("not shown at the request")?;
    assert!(kept.outdated && kept.credentials_id == "credentials");
    assert_eq!(
        f.session.redactor().clean("fixture-old-token"),
        "[secret:oauth2:credentials:access_token]"
    );

    assert_eq!(f.sent()?, "bearer access-token-1");
    // The new token takes the place of the old one with the same name, and of no other.
    let names: Vec<String> = store.reserved("one", PREFIX).into_keys().collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&format!("{old}.other")));
    let settings = names.iter().find_map(|n| n.strip_suffix(".credentials"));
    let hash = settings.and_then(|s| s.strip_prefix("client-"));
    assert_eq!(hash.map(str::len), Some(43), "a SHA-256: {names:?}");

    // Forgetting one works for the names of any version.
    let older = "a.name.without.settings";
    store.set("one", &format!("{PREFIX}{older}"), &token)?;
    let tokens = f.session.token_store();
    for (id, settings) in [("other", old), (older, "")] {
        let listed = tokens.list();
        let listed = listed.iter().find(|t| t.credentials_id == id);
        assert!(listed.is_some_and(|t| t.outdated && t.settings == settings));
        tokens.forget(id, Some(settings))?;
    }
    let left = tokens.list();
    assert_eq!(left.len(), 1);
    assert!(!left[0].outdated && left[0].credentials_id == "credentials");
    Ok(())
}

#[test]
fn settings_differ_wherever_a_line_break_stands() -> TestResult {
    let mut f = Fixture::new("line_breaks")?;
    let mut settings = Vec::new();
    // Joined with line breaks, both would be the same text.
    for (id, scope) in [("a\nb", "c"), ("a", "b\nc")] {
        let vars = BTreeMap::from([pair("id", id), pair("s", scope)]);
        let mut request = f.session.collection()?.items[0].request.clone();
        let mut auth = f.session.collection()?.root_config.auth.clone();
        if let AuthConfig::OAuth2(oauth) = &mut auth {
            oauth.scope = String::from("{{s}}");
        }
        request.auth = auth;
        f.session.runtime_vars = vars;
        let plan = f
            .session
            .plan_run(std::path::Path::new("r.bru"), Some(&request))?;
        let AuthConfig::OAuth2(oauth) = plan.request.auth.clone() else {
            return Err("no OAuth 2".into());
        };
        let sender = Sender {
            plan: &plan,
            runtime: &plan.runtime_vars,
            env: &plan.env_vars,
            policy: RefCell::default(),
        };
        settings.push(sender.settings(&oauth)?);
    }
    assert_ne!(settings[0], settings[1]);
    Ok(())
}

#[test]
fn a_localhost_callback_is_reached_at_both_addresses() -> TestResult {
    let free = Loopback::bind("http://localhost/cb")?;
    let port: u16 = free
        .address()
        .trim_start_matches("http://localhost:")
        .trim_end_matches("/cb")
        .parse()?;
    // The same port, written out.
    drop(free);
    let has_v6 = TcpListener::bind("[::1]:0").is_ok();
    let addresses = if has_v6 {
        vec![format!("127.0.0.1:{port}"), format!("[::1]:{port}")]
    } else {
        vec![format!("127.0.0.1:{port}")]
    };
    for host in addresses {
        let loopback = Loopback::bind(&format!("http://localhost:{port}/cb"))?;
        assert_eq!(loopback.address(), format!("http://localhost:{port}/cb"));
        let to = format!("http://{host}/cb?code=c0de&state=s");
        let browser = std::thread::spawn(move || get(&to).map_err(|e| e.to_string()));
        let never = AtomicBool::new(false);
        let code = loopback.wait("s", Duration::from_secs(20), &never, str::to_string)?;
        assert_eq!(code, "c0de");
        assert!(browser.join().map_err(|_| "browser")??.contains("200 OK"));
    }
    if has_v6 {
        // Another program there would get the answer instead.
        let _other = TcpListener::bind(format!("[::1]:{port}"))?;
        assert!(Loopback::bind(&format!("http://localhost:{port}/cb")).is_err());
        assert!(Loopback::bind(&format!("http://127.0.0.1:{port}/cb")).is_ok());
    }
    Ok(())
}

#[test]
fn port_80_is_used_when_it_is_written_out() {
    // Whether a program may listen there depends on the computer. Another port is wrong anyway.
    for address in ["http://127.0.0.1:80/cb", "http://localhost:80/cb"] {
        match Loopback::bind(address) {
            Ok(loopback) => assert_eq!(loopback.address(), address),
            Err(why) => assert!(why.contains("cannot listen at"), "{why}"),
        }
    }
}

#[test]
fn a_refused_sign_in_shows_no_part_of_a_secret() -> TestResult {
    let mut f = Fixture::new("long_refusal")?;
    f.write(CODE, "")?;
    f.session.set_browser(browser(&f.server, |query| {
        let long = format!("{}cl1ent:secret%2541%20%26x", "x".repeat(192));
        let state = &query["state"];
        vec![format!(
            "error=access_denied&error_description={long}&state={state}"
        )]
    }));
    let refused = f.login().err().ok_or("signed in")?.to_string();
    assert!(refused.contains("access_denied: xxx"), "{refused}");
    assert!(!refused.contains("cl1ent"), "{refused}");
    Ok(())
}
