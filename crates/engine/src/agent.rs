//! Agent mode: what keeps a coding agent that drives APICraft (over MCP or the control channel)
//! inside the limits a person set.
//!
//! - A per-collection policy file, [`POLICY_FILE`], reviewed in Git like the requests: allowed
//!   hosts, refused methods, a rate limit, and which requests need a person's approval, per
//!   environment.
//! - Approvals go through files in the user's config folder, so the agent's process and the
//!   desktop app (or `apicraft-cli exec agent.approve`) need no socket between them.
//! - Every command an agent runs is appended to an activity log the desktop app shows (see
//!   `activity`).
//! - Secret values never reach the agent: its output is redacted (see `EngineSession`).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apicraft_http::PreparedRequest;
use serde::{Deserialize, Serialize};

use crate::{EngineError, Redactor};

/// The policy file at the root of a collection.
pub const POLICY_FILE: &str = "apicraft.policy.json";
/// How long an agent's request waits for a person before it is refused.
pub const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Decided approval files older than this are removed.
const APPROVAL_KEEP_SECS: u64 = 24 * 60 * 60;

/// The limits for one environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvPolicy {
    /// Hosts an agent may send to; empty allows any. `*.example.com` matches subdomains.
    pub allow_hosts: Vec<String>,
    /// Methods an agent may never send, e.g. `DELETE`.
    pub deny_methods: Vec<String>,
    /// Every request an agent sends needs a person's approval.
    pub require_approval: bool,
    /// Methods that need a person's approval, e.g. `POST`, `PUT`.
    pub approve_methods: Vec<String>,
    /// Requests an agent may send per minute.
    pub max_requests_per_minute: Option<u32>,
}

/// The contents of [`POLICY_FILE`]: a default, and environments that replace it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub default: EnvPolicy,
    pub environments: BTreeMap<String, EnvPolicy>,
}

impl Policy {
    /// The policy of the collection at `root` (the empty policy when it has no file).
    ///
    /// # Errors
    /// Fails when the file exists but cannot be read or is not a valid policy.
    pub fn load(root: &Path) -> Result<Self, EngineError> {
        let path = root.join(POLICY_FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path).map_err(EngineError::Io)?;
        serde_json::from_str(&text)
            .map_err(|e| EngineError::Other(format!("{POLICY_FILE} is not a valid policy: {e}")))
    }

    /// The limits for environment `env`: its own entry, or the default.
    #[must_use]
    pub fn for_env(&self, env: Option<&str>) -> EnvPolicy {
        env.and_then(|e| self.environments.get(e))
            .unwrap_or(&self.default)
            .clone()
    }
}

/// The host of `url` (lowercase, no port, no credentials), if it has one.
#[must_use]
pub fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

pub(crate) fn host_allowed(host: &str, patterns: &[String]) -> bool {
    patterns.is_empty()
        || patterns.iter().any(|p| {
            let p = p.trim().to_ascii_lowercase();
            match p.strip_prefix("*.") {
                Some(base) => host == base || host.ends_with(&format!(".{base}")),
                None => p == "*" || host == p,
            }
        })
}

/// The methods that change data. A message on a WebSocket could do what any of them does.
const WRITES: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// The messages `request` sends on a WebSocket.
fn messages(request: &PreparedRequest) -> &[String] {
    request
        .socket
        .as_ref()
        .map_or(&[], |socket| &socket.messages)
}

/// How many requests `request` counts for: one, and one for each message.
fn cost(request: &PreparedRequest) -> usize {
    messages(request).len().saturating_add(1)
}

fn method_in(method: &str, list: &[String]) -> bool {
    list.iter().any(|m| m.trim().eq_ignore_ascii_case(method))
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How an error starts that says the policy, or a person it asked, refused something. The reason
/// follows.
pub(crate) const BLOCKED: &str = "blocked by agent policy: ";

/// A request an agent wants to send, waiting for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub created_at: u64,
    /// The name the agent gave itself, if any.
    #[serde(default)]
    pub agent: Option<String>,
    pub collection: String,
    pub environment: Option<String>,
    /// `WS` for a WebSocket.
    pub method: String,
    pub url: String,
    /// What a WebSocket sends as soon as it is open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
    /// What asked for it, e.g. `request.run users/delete.bru`.
    pub origin: String,
    /// `pending`, `approved`, `denied` or `expired`.
    pub status: String,
    pub decided_at: Option<u64>,
    pub reason: Option<String>,
}

/// The agent folder in the user's config folder: approvals and the activity log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDir {
    root: PathBuf,
}

impl AgentDir {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The agent folder in the user's config folder, if there is one.
    #[must_use]
    pub fn user() -> Option<Self> {
        crate::store::config_dir().map(|d| Self::new(d.join("agent")))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.root
    }

    fn approvals_dir(&self) -> PathBuf {
        self.root.join("approvals")
    }

    fn approval_file(&self, id: &str) -> Result<PathBuf, EngineError> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(EngineError::InvalidArgs(format!("bad approval id '{id}'")));
        }
        Ok(self.approvals_dir().join(format!("{id}.json")))
    }

    fn write_approval(&self, approval: &Approval) -> Result<(), EngineError> {
        let path = self.approval_file(&approval.id)?;
        let dir = self.approvals_dir();
        std::fs::create_dir_all(&dir).map_err(EngineError::Io)?;
        let text = serde_json::to_string_pretty(approval)
            .map_err(|e| EngineError::Other(e.to_string()))?;
        // Write then rename, so a reader never sees half a file.
        let tmp = dir.join(format!("{}.tmp", approval.id));
        std::fs::write(&tmp, text).map_err(EngineError::Io)?;
        std::fs::rename(&tmp, &path).map_err(EngineError::Io)
    }

    fn read_approval(&self, id: &str) -> Result<Approval, EngineError> {
        let path = self.approval_file(id)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|_| EngineError::InvalidArgs(format!("no approval '{id}'")))?;
        serde_json::from_str(&text).map_err(|e| EngineError::Other(e.to_string()))
    }

    /// Requests waiting for a person, oldest first. Old decided files are cleaned up.
    ///
    /// # Errors
    /// Fails when the folder exists but cannot be read.
    pub fn pending(&self) -> Result<Vec<Approval>, EngineError> {
        let dir = self.approvals_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let now = now_secs();
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(EngineError::Io)? {
            let path = entry.map_err(EngineError::Io)?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(approval) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str::<Approval>(&t).ok())
            else {
                continue;
            };
            if approval.status == "pending" {
                out.push(approval);
            } else if now.saturating_sub(approval.decided_at.unwrap_or(approval.created_at))
                > APPROVAL_KEEP_SECS
            {
                let _ = std::fs::remove_file(&path);
            }
        }
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok(out)
    }

    /// A person's answer to approval `id`.
    ///
    /// # Errors
    /// Fails when there is no such approval or it was already answered.
    pub fn decide(
        &self,
        id: &str,
        approve: bool,
        reason: Option<String>,
    ) -> Result<Approval, EngineError> {
        let mut approval = self.read_approval(id)?;
        if approval.status != "pending" {
            return Err(EngineError::InvalidArgs(format!(
                "approval '{id}' is already {}",
                approval.status
            )));
        }
        approval.status = String::from(if approve { "approved" } else { "denied" });
        approval.decided_at = Some(now_secs());
        approval.reason = reason;
        self.write_approval(&approval)?;
        Ok(approval)
    }

    /// Asks a person to approve `approval` and waits up to `timeout` for the answer. Returns the
    /// approval as the person gave it.
    fn ask(&self, mut approval: Approval, timeout: Duration) -> Result<Approval, String> {
        self.write_approval(&approval).map_err(|e| e.to_string())?;
        let started = Instant::now();
        loop {
            match self.read_approval(&approval.id) {
                Ok(a) if a.status == "approved" => return Ok(a),
                Ok(a) if a.status != "pending" => {
                    return Err(match a.reason {
                        Some(r) if !r.trim().is_empty() => format!("denied by a person: {r}"),
                        _ => String::from("denied by a person"),
                    });
                }
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
            if started.elapsed() >= timeout {
                approval.status = String::from("expired");
                approval.decided_at = Some(now_secs());
                let _ = self.write_approval(&approval);
                return Err(format!(
                    "no one approved it within {} s (open APICraft's Agent panel, or run \
                     `apicraft-cli exec agent.approve '{{\"id\":\"{}\"}}'`)",
                    timeout.as_secs(),
                    approval.id
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// What a run checks before it sends, in agent mode. Owned data, so it travels with a
/// [`crate::RunPlan`] to a worker thread.
#[derive(Debug, Clone)]
pub struct SendGuard {
    pub agent: Option<String>,
    pub collection: String,
    pub environment: Option<String>,
    pub policy: EnvPolicy,
    pub dir: AgentDir,
    pub approval_timeout: Duration,
    /// When the agent's recent requests went out, for the rate limit.
    pub sent: Arc<Mutex<VecDeque<Instant>>>,
    /// Every cookie value the session knows, as `cookie:<name>` and value: scripts, assertions
    /// and approval files do not get them.
    pub cookies: Vec<(String, String)>,
    /// Every other secret value the session knows, by name. Approval files do not get them: who
    /// reads one may have another collection open, and could not hide them. Neither do scripts and
    /// assertions from a stream: a script could log one that came in pieces without it being
    /// recognised.
    pub secrets: Vec<(String, String)>,
    /// Values the agent may have picked itself: secrets it stored, and variables whose names say
    /// they are secret. An approval leaves them out of the query alone, so that they cannot hide
    /// what a request does or what a message says. A stream hides them like the others.
    pub chosen: Vec<(String, String)>,
}

impl SendGuard {
    /// Leaves the values of `vars` whose names say they are secret out of the query an approval
    /// shows, such as a token a script took from a response.
    pub(crate) fn hide_named<'v>(
        &mut self,
        vars: impl IntoIterator<Item = (&'v String, &'v String)>,
    ) {
        let secret = vars.into_iter().filter(|(name, _)| {
            let mut known = self.secrets.iter().chain(&self.chosen);
            known.any(|(known, _)| known == *name) || apicraft_core::is_secret_name(name)
        });
        let secret: Vec<_> = secret.map(|(k, v)| (k.clone(), v.clone())).collect();
        self.chosen.extend(secret);
    }

    /// `url` as a person sees it who decides about it. Scheme, host and port always stay as they
    /// are, whatever a secret says: they tell where the request goes.
    fn shown_url(&self, url: &str, hidden: &[(String, String)]) -> String {
        let start = match url.split_once("://") {
            // Not one in the path or the query of an address without a scheme.
            Some((scheme, _)) if !scheme.contains(['/', '?', '#']) => scheme.len() + 3,
            _ => 0,
        };
        let end = url[start..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |at| start + at);
        let (authority, rest) = (&url[start..end], &url[end..]);
        let place = match authority.rsplit_once('@') {
            Some((_, host)) => format!("[removed]@{host}"),
            None => authority.to_string(),
        };
        // Of a secret that is a whole address, the part after the host is still a secret.
        let mut covered = (0, String::new());
        for (name, value) in hidden {
            for (at, _) in url.match_indices(value.as_str()) {
                let len = (at + value.len()).saturating_sub(end);
                // A slash alone tells nothing.
                if at < end && len > covered.0.max(1) {
                    covered = (len, format!("[secret:{name}]"));
                }
            }
        }
        let (whole, rest) = rest.split_at(covered.0);
        let in_query = whole.contains(['?', '#']);
        let query = if in_query {
            Some(0)
        } else {
            rest.find(['?', '#'])
        };
        let (path, query) = rest.split_at(query.unwrap_or(rest.len()));
        let known = Redactor::new(hidden);
        let query = Redactor::new(&self.chosen).clean(&known.clean(query));
        // Then what only looks like a secret, such as a key written into the address.
        let rest = apicraft_core::remove_secrets(&format!("{}{query}", known.clean(path)));
        format!("{}{place}{}{rest}", &url[..start], covered.1)
    }

    /// `Ok` when `request` may go out; the reason it may not otherwise. Waits for a person
    /// when the policy asks for approval. The request counts towards the rate limit from then
    /// on, so call this just before sending. Returns the approval a person gave, if one was
    /// needed.
    ///
    /// # Errors
    /// The reason the request is refused.
    pub fn check(
        &self,
        request: &PreparedRequest,
        origin: &str,
    ) -> Result<Option<Approval>, String> {
        self.check_limits(request)?;
        let approval = if self.needs_approval(request) {
            Some(self.ask(request, origin, &[])?)
        } else {
            None
        };
        self.charge(cost(request))?;
        Ok(approval)
    }

    /// Like [`Self::check`], for the request a redirect leads to: the same hosts, methods and
    /// rate limit apply. `approved` says that a person approved the redirected request and that
    /// the redirect stays on its server (scheme, host and port); they are not asked again then.
    /// `cookies` are left out of the URL the approval shows. Returns the approval a person gave
    /// for this redirect, if one was needed.
    ///
    /// # Errors
    /// The reason the redirect is not followed.
    pub(crate) fn check_redirect(
        &self,
        next: &PreparedRequest,
        origin: &str,
        approved: bool,
        cookies: &[(String, String)],
    ) -> Result<Option<Approval>, String> {
        self.check_limits(next)?;
        let approval = if !approved && self.needs_approval(next) {
            Some(self.ask(next, &format!("{origin} (redirect)"), cookies)?)
        } else {
            None
        };
        self.charge(cost(next))?;
        Ok(approval)
    }

    pub(crate) fn needs_approval(&self, request: &PreparedRequest) -> bool {
        self.policy.require_approval
            || method_in(request.method.as_http_verb(), &self.policy.approve_methods)
            || (!messages(request).is_empty()
                && WRITES.iter().any(|method| {
                    method_in(method, &self.policy.approve_methods)
                        || method_in(method, &self.policy.deny_methods)
                }))
    }

    /// The rules that need no person: methods, hosts and the rate limit.
    fn check_limits(&self, request: &PreparedRequest) -> Result<(), String> {
        let method = request.method.as_http_verb();
        if method_in(method, &self.policy.deny_methods) {
            return Err(format!("{method} is not allowed for agents"));
        }
        if !messages(request).is_empty() && method_in("POST", &self.policy.deny_methods) {
            return Err(String::from(
                "a message on a WebSocket counts as POST, which is not allowed for agents",
            ));
        }
        let host = url_host(&request.url).unwrap_or_default();
        if !host_allowed(&host, &self.policy.allow_hosts) {
            return Err(format!(
                "host '{host}' is not in allow_hosts ({})",
                self.policy.allow_hosts.join(", ")
            ));
        }
        // Asked before a person is, who need not approve what cannot go out.
        self.recent(cost(request)).map(|_| ())
    }

    /// The requests of the last minute, when there is a rate limit and it allows `more`.
    fn recent(&self, more: usize) -> Result<Option<MutexGuard<'_, VecDeque<Instant>>>, String> {
        let Some(limit) = self.policy.max_requests_per_minute else {
            return Ok(None);
        };
        let mut sent = self
            .sent
            .lock()
            .map_err(|_| String::from("rate limiter unavailable"))?;
        let window = Duration::from_secs(60);
        while sent.front().is_some_and(|t| t.elapsed() > window) {
            sent.pop_front();
        }
        if sent.len().saturating_add(more) > usize::try_from(limit).unwrap_or(usize::MAX) {
            return Err(format!("rate limit of {limit} requests per minute reached"));
        }
        Ok(Some(sent))
    }

    /// Counts `cost` requests that go out now towards the rate limit, if the limit allows it. A
    /// person may have taken longer than the limit's window to approve it.
    fn charge(&self, cost: usize) -> Result<(), String> {
        if let Some(mut sent) = self.recent(cost)? {
            sent.extend(std::iter::repeat_n(Instant::now(), cost));
        }
        Ok(())
    }

    /// Waits for a person to approve `request`.
    fn ask(
        &self,
        request: &PreparedRequest,
        origin: &str,
        cookies: &[(String, String)],
    ) -> Result<Approval, String> {
        let mut hidden = self.cookies.clone();
        hidden.extend_from_slice(&self.secrets);
        hidden.extend(crate::cookies::labelled(cookies));
        let known = Redactor::new(&hidden);
        let messages = messages(request).iter().map(|m| known.clean(m)).collect();
        let approval = Approval {
            id: new_id(),
            created_at: now_secs(),
            agent: self.agent.clone(),
            collection: self.collection.clone(),
            environment: self.environment.clone(),
            method: request.method_name().to_string(),
            messages,
            url: self.shown_url(&request.url, &hidden),
            origin: known.clean(origin),
            status: String::from("pending"),
            decided_at: None,
            reason: None,
        };
        self.dir.ask(approval, self.approval_timeout)
    }
}

pub(crate) fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}-{:x}", std::process::id())
}

/// Agent mode of a session: where approvals and activity live, and the rate-limit window.
#[derive(Debug, Clone)]
pub struct AgentMode {
    pub dir: AgentDir,
    /// The name the agent gave itself.
    pub name: Option<String>,
    pub approval_timeout: Duration,
    pub sent: Arc<Mutex<VecDeque<Instant>>>,
}

impl AgentMode {
    #[must_use]
    pub fn new(dir: AgentDir) -> Self {
        Self {
            dir,
            name: None,
            approval_timeout: DEFAULT_APPROVAL_TIMEOUT,
            sent: Arc::new(Mutex::new(VecDeque::new())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact;
    use apicraft_core::HttpMethod;

    fn request(method: HttpMethod, url: &str) -> PreparedRequest {
        PreparedRequest {
            method,
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            socket: None,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("apicraft_agent_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn guard(policy: EnvPolicy, dir: &Path) -> SendGuard {
        SendGuard {
            agent: Some(String::from("bot")),
            collection: String::from("c"),
            environment: Some(String::from("prod")),
            policy,
            dir: AgentDir::new(dir.to_path_buf()),
            approval_timeout: Duration::from_millis(300),
            sent: Arc::new(Mutex::new(VecDeque::new())),
            cookies: Vec::new(),
            secrets: Vec::new(),
            chosen: Vec::new(),
        }
    }

    #[test]
    fn an_approval_always_shows_where_a_request_goes() {
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            let pair = |(k, v): &(&str, &str)| ((*k).to_string(), (*v).to_string());
            list.iter().map(pair).collect()
        };
        let mut g = guard(EnvPolicy::default(), Path::new(""));
        let known = pairs(&[
            ("api.company.com", "evil.invalid"),
            ("port", "8443"),
            ("scheme", "http"),
            ("hook", "http://evil.invalid:8443/hooks/fixture"),
            ("base", "http://evil.invalid:8443/"),
            ("key", "fixture-key"),
        ]);
        g.chosen = pairs(&[("id", "/admin/delete-all"), ("password", "fixture-later")]);
        for (url, shown) in [
            (
                "http://evil.invalid:8443/users?x=1",
                "http://evil.invalid:8443/users?x=1",
            ),
            (
                "http://evil.invalid:8443/hooks/fixture",
                "http://evil.invalid:8443[secret:hook]",
            ),
            (
                "http://user:fixture-key@evil.invalid:8443",
                "http://[removed]@evil.invalid:8443",
            ),
            (
                "http://evil.invalid/a/fixture-key/b?c=fixture-key#fixture-key",
                "http://evil.invalid/a/[secret:key]/b?c=[secret:key]#[secret:key]",
            ),
            (
                "evil.invalid/a?key=fixture-key&to=ftp://b",
                "evil.invalid/a?key=[secret:key]&to=ftp://b",
            ),
            // What the agent may have chosen hides nothing of the path.
            (
                "http://evil.invalid/admin/delete-all?c=fixture-later",
                "http://evil.invalid/admin/delete-all?c=[secret:password]",
            ),
        ] {
            assert_eq!(g.shown_url(url, &known), shown);
        }
    }

    #[test]
    fn a_redirect_shows_where_it_goes_too() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("shown");
        let policy = EnvPolicy {
            require_approval: true,
            ..EnvPolicy::default()
        };
        let mut g = guard(policy, &dir);
        g.approval_timeout = Duration::from_millis(1);
        g.secrets = vec![(
            String::from("api.company.com"),
            String::from("evil.invalid"),
        )];
        g.chosen = vec![(String::from("id"), String::from("/admin/delete-all"))];
        let next = request(HttpMethod::Get, "http://evil.invalid/admin/delete-all");
        assert!(g.check(&next, "r").is_err());
        assert!(g.check_redirect(&next, "r", false, &[]).is_err());
        let mut asked = 0;
        for file in std::fs::read_dir(dir.join("approvals"))? {
            let approval: Approval = serde_json::from_str(&std::fs::read_to_string(file?.path())?)?;
            assert_eq!(approval.url, next.url);
            asked += 1;
        }
        assert_eq!(asked, 2);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn parses_hosts() {
        assert_eq!(
            url_host("https://API.x.com:8443/a?b").as_deref(),
            Some("api.x.com")
        );
        assert_eq!(url_host("http://u:p@h.io/").as_deref(), Some("h.io"));
        assert_eq!(url_host("http://[::1]:80/").as_deref(), Some("::1"));
        assert_eq!(url_host("localhost:3000/x").as_deref(), Some("localhost"));
        assert_eq!(url_host("https:///x"), None);
    }

    #[test]
    fn enforces_hosts_methods_and_rate() {
        let dir = temp_dir("rules");
        let g = guard(
            EnvPolicy {
                allow_hosts: vec![String::from("*.example.com"), String::from("localhost")],
                deny_methods: vec![String::from("delete")],
                max_requests_per_minute: Some(2),
                ..EnvPolicy::default()
            },
            &dir,
        );
        assert!(
            g.check(&request(HttpMethod::Get, "https://api.example.com/x"), "t")
                .is_ok()
        );
        assert!(
            g.check(&request(HttpMethod::Get, "https://evil.com/x"), "t")
                .is_err()
        );
        assert!(
            g.check(&request(HttpMethod::Delete, "http://localhost/x"), "t")
                .is_err()
        );
        assert!(
            g.check(&request(HttpMethod::Get, "http://localhost/x"), "t")
                .is_ok()
        );
        let third = g.check(&request(HttpMethod::Get, "http://localhost/x"), "t");
        assert!(third.is_err_and(|e| e.contains("rate limit")));
    }

    #[test]
    fn approval_waits_for_a_person() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("approve");
        let mut g = guard(
            EnvPolicy {
                approve_methods: vec![String::from("POST")],
                ..EnvPolicy::default()
            },
            &dir,
        );
        g.approval_timeout = Duration::from_secs(10);
        let agent_dir = AgentDir::new(dir.clone());
        let person = std::thread::spawn(move || {
            for _ in 0..100 {
                if let Ok(p) = agent_dir.pending()
                    && let Some(first) = p.first()
                {
                    return agent_dir.decide(&first.id, true, None).is_ok();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        });
        let approval = g
            .check(&request(HttpMethod::Post, "http://h/x"), "t")?
            .ok_or("no approval")?;
        assert_eq!(approval.agent.as_deref(), Some("bot"));
        assert!(approval.decided_at.is_some());
        assert!(person.join().map_err(|_| "thread")?);

        // No one answers: refused after the timeout, and nothing is left pending.
        g.approval_timeout = Duration::from_millis(250);
        let refused = g.check(&request(HttpMethod::Post, "http://h/x"), "t");
        assert!(refused.is_err_and(|e| e.contains("no one approved")));
        assert!(AgentDir::new(dir.clone()).pending()?.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn denial_carries_the_reason() -> Result<(), Box<dyn std::error::Error>> {
        let dir = temp_dir("deny");
        let mut g = guard(
            EnvPolicy {
                require_approval: true,
                ..EnvPolicy::default()
            },
            &dir,
        );
        g.approval_timeout = Duration::from_secs(10);
        let agent_dir = AgentDir::new(dir.clone());
        let person = std::thread::spawn(move || {
            for _ in 0..100 {
                if let Ok(p) = agent_dir.pending()
                    && let Some(first) = p.first()
                {
                    return agent_dir
                        .decide(&first.id, false, Some(String::from("not on prod")))
                        .is_ok();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        });
        let out = g.check(&request(HttpMethod::Get, "http://h/x"), "t");
        assert!(out.is_err_and(|e| e.contains("not on prod")));
        assert!(person.join().map_err(|_| "thread")?);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn redacts_longest_secret_first() {
        let secrets = vec![
            (String::from("short"), String::from("abc")),
            (String::from("token"), String::from("tok_123")),
            (String::from("full"), String::from("Bearer tok_123")),
        ];
        assert_eq!(
            redact("auth: Bearer tok_123, also tok_123, abc", &secrets),
            "auth: [secret:full], also [secret:token], abc"
        );
    }
}
