//! The APICraft engine: every user-visible action is an [`EngineCommand`] with a dotted id in
//! [`COMMAND_CATALOG`]. The desktop GUI, the CLI and the MCP server all dispatch the same
//! commands on an [`EngineSession`]; [`EngineSession::dispatch_json`] is the JSON control channel
//! they share.

mod activity;
mod agent;
mod catalog;
mod changes;
mod check;
mod cookies;
mod import;
mod json;
mod keychain;
mod limits;
mod live;
mod mask;
mod oauth;
mod run;
mod secrets;
mod slash;
mod store;
mod verify;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apicraft_core::{
    AuthConfig, BruEnvironment, BruRequest, Collection, CollectionError, HttpMethod, KeyValue,
    load_collection, parse_bru_request, serialize_bru_environment, serialize_bru_request,
};
use apicraft_http::HttpError;

pub use apicraft_http::{
    HttpResponse, HttpTransport, MAX_STREAM_COUNT, ServerEvent, SocketMessage, StreamEnd,
    StreamInfo, StreamKind, StreamLimits, StreamNews, TransportOptions, UreqTransport,
    parse_events,
};
use serde::Serialize;

pub use activity::{
    ActivityEntry, ActivityRequest, ComparedRun, PersonApproval, PolicyOutcome, RequestOutcome,
    RunComparison,
};
pub use agent::{
    AgentDir, AgentMode, Approval, EnvPolicy, POLICY_FILE, Policy, SendGuard, url_host,
};
pub use apicraft_core::Unsupported;
pub use catalog::{COMMAND_CATALOG, CommandSpec, ParamSpec, command_spec};
pub use changes::{RunChanges, RunStart};
pub use check::{CheckChange, CheckEntry, CheckReport, SnapshotState};
pub use cookies::{CookieStore, CookieView};
pub use import::{ImportReport, ImportSummary, ImportedRequestReport, parse_document};
pub use keychain::{Keychain, KeychainChoice, SECRET_STORE_VAR, SystemKeychain, system_keychain};
pub use limits::SecretRules;
pub use live::{Live, StreamSink};
pub use mask::{Redactor, redact};
pub use oauth::{Browser, LoginPlan, TokenStore, TokenView, system_browser};
pub use run::{
    HistoryEntry, RunPlan, RunReport, RunResult, RunnerEntry, RunnerReport, SentRequest,
};
pub use secrets::{SecretLimit, SecretStatus, SecretStore};
pub use store::{file_stem_for, safe_join};
pub use verify::{Change, DiffReport, SNAPSHOT_DIR, Snapshot};

/// The shortest secret left out of the collection's files. A shorter one, such as a port in
/// `.env`, would hide unrelated fields of a response.
const MIN_IN_FILES: usize = 8;
/// How many runs the session history keeps.
const HISTORY_LIMIT: usize = 200;
/// What `env.get` shows for a secret value unless asked to reveal it.
pub const MASK: &str = "********";

#[derive(Debug)]
pub enum EngineError {
    NoCollectionOpen,
    EnvironmentNotFound(String),
    RequestNotFound(String),
    UnknownCommand(String),
    InvalidArgs(String),
    InvalidPath(String),
    AlreadyExists(String),
    Collection(CollectionError),
    Http(HttpError),
    Io(std::io::Error),
    Parse(apicraft_core::BruParseError),
    Other(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCollectionOpen => f.write_str("no collection is currently open"),
            Self::EnvironmentNotFound(name) => write!(f, "environment not found: '{name}'"),
            Self::RequestNotFound(path) => write!(f, "request not found: '{path}'"),
            Self::UnknownCommand(id) => write!(f, "unknown command '{id}'"),
            Self::InvalidArgs(msg) => write!(f, "invalid arguments: {msg}"),
            Self::InvalidPath(p) => write!(f, "path must stay inside the collection: '{p}'"),
            Self::AlreadyExists(p) => write!(f, "already exists: '{p}'"),
            Self::Collection(e) => write!(f, "{e}"),
            Self::Http(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse(e) => write!(f, "{e}"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for EngineError {}

/// Every command, with its arguments. [`EngineCommand::id`] is its catalog id.
#[derive(Debug, Clone)]
pub enum EngineCommand {
    ListCommands,
    OpenCollection {
        path: PathBuf,
    },
    CreateCollection {
        path: PathBuf,
        name: Option<String>,
    },
    ReloadCollection,
    CollectionInfo,
    ListRequests,
    RunCollection {
        folder: Option<PathBuf>,
        stop_on_failure: bool,
    },
    /// Runs every request once and compares each response with its snapshot. The report has no
    /// values from responses.
    CheckCollection {
        folder: Option<PathBuf>,
    },
    CreateFolder {
        path: PathBuf,
    },
    ListEnvironments,
    SelectEnvironment {
        name: Option<String>,
    },
    GetEnvironment {
        name: Option<String>,
        reveal: bool,
    },
    CreateEnvironment {
        name: String,
    },
    SetEnvVar {
        env: Option<String>,
        key: String,
        value: String,
        secret: bool,
    },
    RemoveEnvVar {
        env: Option<String>,
        key: String,
    },
    /// Limits a secret to some hosts; none removes the limit.
    LimitSecret {
        env: Option<String>,
        key: String,
        hosts: Vec<String>,
    },
    SecretStatus,
    /// Starts again after the system keychain has lost the secrets.
    ResetSecrets,
    /// Gets a new OAuth 2 token for the settings of a request.
    OAuthLogin {
        relative_path: PathBuf,
    },
    OAuthStatus,
    /// Forgets a token of the active environment.
    OAuthLogout {
        /// The settings' `credentials_id`.
        id: Option<String>,
        /// Only the token with these [`TokenView::settings`]; otherwise all with that name.
        settings: Option<String>,
    },
    ListVars,
    SetVar {
        key: String,
        value: String,
    },
    ClearVars,
    /// The cookies of the active environment.
    ListCookies {
        reveal: bool,
    },
    ClearCookies {
        domain: Option<String>,
        name: Option<String>,
    },
    EnableCookies {
        enabled: bool,
    },
    GetRequest {
        relative_path: PathBuf,
    },
    CreateRequest {
        folder: Option<PathBuf>,
        name: String,
        method: Option<HttpMethod>,
        url: Option<String>,
    },
    SaveRequest {
        relative_path: PathBuf,
        request: Box<BruRequest>,
    },
    RenameRequest {
        relative_path: PathBuf,
        name: String,
    },
    /// Moves a request file into `folder` (relative to the root; empty means the root).
    MoveRequest {
        relative_path: PathBuf,
        folder: PathBuf,
    },
    DuplicateRequest {
        relative_path: PathBuf,
    },
    DeleteRequest {
        relative_path: PathBuf,
    },
    RunRequest {
        relative_path: PathBuf,
        draft: Option<Box<BruRequest>>,
        /// Variables for this run only, e.g. the inputs of a request's MCP tool.
        vars: BTreeMap<String, String>,
        /// When to stop a response that is a stream.
        limits: StreamLimits,
    },
    RequestVars {
        relative_path: PathBuf,
    },
    SnapshotRequest {
        relative_path: PathBuf,
        /// Paths every later diff leaves out, e.g. `res.body.createdAt`.
        ignore: Vec<String>,
    },
    DiffRequest {
        relative_path: PathBuf,
        ignore: Vec<String>,
    },
    DiffCollection {
        folder: Option<PathBuf>,
    },
    SuggestAssertions {
        relative_path: PathBuf,
        /// Add the suggestions the request does not have yet to its file.
        save: bool,
    },
    Import {
        /// One OpenAPI file, a Postman collection with its environments, or Insomnia exports.
        files: Vec<PathBuf>,
        /// Folder of the collection to import into (empty for the root).
        folder: PathBuf,
        /// Environment for the imported variables (default: the exported one, else the active
        /// one, else one named after the format).
        environment: Option<String>,
        overwrite: bool,
    },
    ImportOpenApi {
        /// The OpenAPI or Swagger file, JSON or YAML.
        file: PathBuf,
        /// Folder of the collection to import into (empty for the root).
        folder: PathBuf,
        /// Environment for the imported variables (default: the active one, else `openapi`).
        environment: Option<String>,
        overwrite: bool,
    },
    RunFile {
        path: PathBuf,
        vars: BTreeMap<String, String>,
        limits: StreamLimits,
    },
    ExportCurl {
        relative_path: PathBuf,
        draft: Option<Box<BruRequest>>,
    },
    ListHistory,
    AgentPolicy,
    AgentActivity {
        limit: usize,
    },
    /// Compares the response of a logged agent request with the previous one.
    CompareRuns {
        id: String,
    },
    ListApprovals,
    DecideApproval {
        id: String,
        approve: bool,
        reason: Option<String>,
    },
}

impl EngineCommand {
    /// The command's catalog id.
    #[must_use]
    pub fn id(&self) -> &'static str {
        match self {
            Self::ListCommands => "app.commands",
            Self::OpenCollection { .. } => "collection.open",
            Self::CreateCollection { .. } => "collection.create",
            Self::ReloadCollection => "collection.reload",
            Self::CollectionInfo => "collection.info",
            Self::ListRequests => "collection.list",
            Self::RunCollection { .. } => "collection.run",
            Self::CheckCollection { .. } => "collection.check",
            Self::CreateFolder { .. } => "folder.create",
            Self::ListEnvironments => "env.list",
            Self::SelectEnvironment { .. } => "env.select",
            Self::GetEnvironment { .. } => "env.get",
            Self::CreateEnvironment { .. } => "env.create",
            Self::SetEnvVar { .. } => "env.set_var",
            Self::RemoveEnvVar { .. } => "env.remove_var",
            Self::LimitSecret { .. } => "secrets.limit",
            Self::SecretStatus => "secrets.status",
            Self::ResetSecrets => "secrets.reset",
            Self::OAuthLogin { .. } => "oauth.login",
            Self::OAuthStatus => "oauth.status",
            Self::OAuthLogout { .. } => "oauth.logout",
            Self::ListVars => "vars.list",
            Self::SetVar { .. } => "vars.set",
            Self::ClearVars => "vars.clear",
            Self::ListCookies { .. } => "cookies.list",
            Self::ClearCookies { .. } => "cookies.clear",
            Self::EnableCookies { .. } => "cookies.enable",
            Self::GetRequest { .. } => "request.get",
            Self::CreateRequest { .. } => "request.create",
            Self::SaveRequest { .. } => "request.save",
            Self::RenameRequest { .. } => "request.rename",
            Self::MoveRequest { .. } => "request.move",
            Self::DuplicateRequest { .. } => "request.duplicate",
            Self::DeleteRequest { .. } => "request.delete",
            Self::RunRequest { .. } => "request.run",
            Self::RequestVars { .. } => "request.vars",
            Self::Import { .. } => "collection.import",
            Self::ImportOpenApi { .. } => "collection.import_openapi",
            Self::SnapshotRequest { .. } => "request.snapshot",
            Self::DiffRequest { .. } => "request.diff",
            Self::DiffCollection { .. } => "collection.diff",
            Self::SuggestAssertions { .. } => "request.suggest_assertions",
            Self::RunFile { .. } => "request.run_file",
            Self::ExportCurl { .. } => "request.curl",
            Self::ListHistory => "history.list",
            Self::AgentPolicy => "agent.policy",
            Self::AgentActivity { .. } => "agent.activity",
            Self::CompareRuns { .. } => "agent.compare",
            Self::ListApprovals => "agent.approvals",
            Self::DecideApproval { approve: true, .. } => "agent.approve",
            Self::DecideApproval { approve: false, .. } => "agent.deny",
        }
    }
}

/// A `{{variable}}` a request reads, and the value it has now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestVar {
    pub name: String,
    pub value: Option<String>,
}

/// A line of `collection.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestSummary {
    #[serde(serialize_with = "crate::slash::path")]
    pub path: PathBuf,
    pub method: String,
    pub name: String,
    pub url: String,
    pub seq: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CollectionInfo {
    pub name: String,
    pub root: PathBuf,
    pub request_count: usize,
    pub environment_count: usize,
    #[serde(serialize_with = "crate::slash::vec")]
    pub folders: Vec<PathBuf>,
    pub active_environment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvVarView {
    pub key: String,
    pub value: String,
    pub enabled: bool,
    pub secret: bool,
    /// The hosts a secret may be sent to; empty for any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvironmentView {
    pub name: String,
    pub vars: Vec<EnvVarView>,
}

/// What a command returns.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandOutput {
    Commands {
        commands: Vec<CommandSpec>,
    },
    CollectionOpened {
        name: String,
        request_count: usize,
        environment_count: usize,
    },
    Collection(CollectionInfo),
    RequestList {
        requests: Vec<RequestSummary>,
    },
    EnvironmentList {
        environments: Vec<String>,
        active: Option<String>,
    },
    EnvironmentSelected {
        name: Option<String>,
    },
    Environment(EnvironmentView),
    Secrets(SecretStatus),
    Token(TokenView),
    Tokens {
        environment: Option<String>,
        tokens: Vec<TokenView>,
    },
    Vars {
        vars: BTreeMap<String, String>,
    },
    Cookies {
        /// Whether requests send and store cookies.
        enabled: bool,
        /// The environment whose jar this is.
        environment: Option<String>,
        cookies: Vec<CookieView>,
    },
    CookiesCleared {
        removed: usize,
    },
    RequestDetails {
        #[serde(serialize_with = "crate::slash::path")]
        path: PathBuf,
        request: Box<BruRequest>,
    },
    Written {
        #[serde(serialize_with = "crate::slash::path")]
        path: PathBuf,
    },
    Renamed {
        #[serde(serialize_with = "crate::slash::path")]
        from: PathBuf,
        #[serde(serialize_with = "crate::slash::path")]
        to: PathBuf,
    },
    Moved {
        #[serde(serialize_with = "crate::slash::path")]
        from: PathBuf,
        #[serde(serialize_with = "crate::slash::path")]
        to: PathBuf,
    },
    Deleted {
        #[serde(serialize_with = "crate::slash::path")]
        path: PathBuf,
    },
    Response(Box<RunReport>),
    Imported(ImportReport),
    SnapshotSaved {
        /// The snapshot file, relative to the collection root.
        #[serde(serialize_with = "crate::slash::path")]
        file: PathBuf,
        status: u16,
        ignore: Vec<String>,
    },
    Diff(DiffReport),
    CollectionDiff {
        entries: Vec<DiffReport>,
        matched: usize,
        changed: usize,
        /// Requests without a snapshot, not run.
        #[serde(serialize_with = "crate::slash::vec")]
        missing: Vec<PathBuf>,
    },
    Assertions {
        assertions: Vec<KeyValue>,
        saved: bool,
    },
    RequestVars {
        #[serde(serialize_with = "crate::slash::path")]
        path: PathBuf,
        variables: Vec<RequestVar>,
    },
    CollectionRun(RunnerReport),
    CollectionCheck(CheckReport),
    Curl {
        command: String,
    },
    History {
        entries: Vec<HistoryEntry>,
    },
    AgentPolicy {
        /// The policy file of the open collection.
        file: Option<PathBuf>,
        exists: bool,
        agent_mode: bool,
        environment: Option<String>,
        policy: EnvPolicy,
    },
    Activity {
        entries: Vec<ActivityEntry>,
    },
    RunComparison(Box<RunComparison>),
    Approvals {
        approvals: Vec<Approval>,
    },
    Approval(Approval),
    Done,
}

/// One APICraft session: the open collection, the active environment, runtime variables and
/// history.
#[derive(Debug)]
pub struct EngineSession<T: HttpTransport + 'static = UreqTransport> {
    collection: Option<Collection>,
    active_env: Option<String>,
    runtime_vars: BTreeMap<String, String>,
    /// Secret values given for this session alone, by name.
    given_secrets: Vec<(String, String)>,
    /// Secrets an agent stored in this session, by name. It picked the values, so they must not
    /// hide from a person what the agent asks for.
    chosen_secrets: BTreeSet<(String, String)>,
    /// Environment values changed by scripts in this session, per environment.
    env_overrides: BTreeMap<String, BTreeMap<String, String>>,
    /// When those and the runtime variables were changed.
    ledger: changes::Ledger,
    secrets: SecretStore,
    /// Where the secrets of the collections opened from now on go.
    keychain: KeychainChoice,
    browser: oauth::SessionBrowser,
    unsaved_tokens: oauth::Unsaved,
    /// Every OAuth 2 token runs of this session used or received, by name.
    seen_tokens: BTreeSet<(String, String)>,
    cookies: CookieStore,
    cookie_wait: std::time::Duration,
    /// Every cookie value runs of this session sent or received, by name. Kept after a cookie is
    /// gone from the jar, because variables and responses may still hold its value.
    seen_cookies: BTreeSet<(String, String)>,
    history: Vec<HistoryEntry>,
    transport: Arc<T>,
    /// Where approvals and the activity log live (the user's config folder by default).
    agent_dir: Option<AgentDir>,
    /// Set when an agent drives this session (MCP, `control --agent`).
    agent: Option<AgentMode>,
    /// The requests of the agent's command that is running, for the activity log.
    finished: Vec<activity::FinishedRequest>,
    /// Who hears of streams in the runs of this session.
    live: Live,
}

impl Default for EngineSession<UreqTransport> {
    fn default() -> Self {
        Self::new(UreqTransport::default())
    }
}

impl EngineSession<UreqTransport> {
    /// A session whose transport uses `options`.
    #[must_use]
    pub fn with_options(options: TransportOptions) -> Self {
        Self::new(UreqTransport::new(options))
    }
}

impl<T: HttpTransport + 'static> EngineSession<T> {
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self {
            collection: None,
            active_env: None,
            runtime_vars: BTreeMap::new(),
            given_secrets: Vec::new(),
            chosen_secrets: BTreeSet::new(),
            env_overrides: BTreeMap::new(),
            ledger: changes::Ledger::default(),
            secrets: SecretStore::default(),
            keychain: Err(String::from(
                "this program does not use the system keychain",
            )),
            browser: oauth::SessionBrowser::default(),
            unsaved_tokens: oauth::Unsaved::default(),
            live: Live::default(),
            seen_tokens: BTreeSet::new(),
            cookies: CookieStore::default(),
            cookie_wait: cookies::LOCK_WAIT,
            seen_cookies: BTreeSet::new(),
            history: Vec::new(),
            transport: Arc::new(transport),
            agent_dir: AgentDir::user(),
            agent: None,
            finished: Vec::new(),
        }
    }

    /// Puts the session in agent mode: the collection's policy applies to every request, output
    /// is redacted, and every command is logged.
    pub fn enable_agent_mode(&mut self) {
        if let Some(dir) = self.agent_dir.clone() {
            self.agent = Some(AgentMode::new(dir));
        }
    }

    /// Keeps approvals and the activity log in `dir` instead of the user's config folder.
    pub fn set_agent_dir(&mut self, dir: PathBuf) {
        let dir = AgentDir::new(dir);
        if let Some(mode) = &mut self.agent {
            mode.dir = dir.clone();
        }
        self.agent_dir = Some(dir);
    }

    /// How long an agent's request waits for a person's approval.
    pub fn set_approval_timeout(&mut self, timeout: std::time::Duration) {
        if let Some(mode) = &mut self.agent {
            mode.approval_timeout = timeout;
        }
    }

    /// The name the activity log and approvals show for the agent, in agent mode. An agent
    /// chooses it itself, so it tells agents apart but proves nothing.
    pub fn set_agent_name(&mut self, name: &str) {
        if let Some(mode) = &mut self.agent {
            mode.name = activity::agent_name(name);
        }
    }

    /// The name set with [`Self::set_agent_name`].
    #[must_use]
    pub fn agent_name(&self) -> Option<&str> {
        self.agent.as_ref()?.name.as_deref()
    }

    #[must_use]
    pub fn is_agent_mode(&self) -> bool {
        self.agent.is_some()
    }

    fn agent_dir(&self) -> Result<&AgentDir, EngineError> {
        self.agent_dir.as_ref().ok_or_else(|| {
            EngineError::Other(String::from(
                "no config folder for agent approvals (set APICRAFT_CONFIG_DIR)",
            ))
        })
    }

    /// The guard a run checks before it sends, in agent mode. Fails closed: a broken policy
    /// file stops every agent request.
    fn send_guard(&self) -> Result<Option<SendGuard>, EngineError> {
        let Some(mode) = &self.agent else {
            return Ok(None);
        };
        let (collection, policy) = match &self.collection {
            Some(col) => (col.name.clone(), Policy::load(&col.root)?),
            None => (String::new(), Policy::default()),
        };
        Ok(Some(SendGuard {
            agent: mode.name.clone(),
            collection,
            environment: self.active_env.clone(),
            policy: policy.for_env(self.active_env.as_deref()),
            dir: mode.dir.clone(),
            approval_timeout: mode.approval_timeout,
            sent: Arc::clone(&mode.sent),
            cookies: self.unread_values(),
            secrets: self.persons_secrets(),
            chosen: (self.chosen_secrets.iter().cloned())
                .chain(self.written_secrets())
                .collect(),
        }))
    }

    /// Every secret value the session knows, without those an agent stored and those written in
    /// the collection's files, which an agent may edit.
    fn persons_secrets(&self) -> Vec<(String, String)> {
        let mut out = self.known_secrets();
        out.retain(|pair| !self.chosen_secrets.contains(pair));
        out
    }

    /// Remembers which of `secrets`, about to be stored, an agent picked. One a person knew before
    /// stays theirs.
    fn note_chosen(&mut self, secrets: &[(String, String)]) {
        if !self.is_agent_mode() {
            return;
        }
        let known: BTreeSet<String> = self.persons_secrets().into_iter().map(|(_, v)| v).collect();
        let new = secrets.iter().filter(|(_, value)| !known.contains(value));
        self.chosen_secrets.extend(new.cloned());
    }

    /// Keeps the secrets of collections opened from now on in `keychain`. Without this call they
    /// stay in the user's config folder; the desktop app and the CLI pass [`system_keychain`].
    pub fn set_keychain(&mut self, keychain: KeychainChoice) {
        self.keychain = keychain;
    }

    /// The keychain set with [`Self::set_keychain`].
    pub fn keychain(&self) -> KeychainChoice {
        self.keychain.clone()
    }

    /// Keeps the secrets of the open collection in `store`, until another one is opened.
    pub fn set_secret_store(&mut self, store: SecretStore) {
        self.secrets = store;
    }

    /// Where the secrets of the open collection are, and which are limited to some hosts.
    #[must_use]
    pub fn secret_status(&self) -> SecretStatus {
        self.secrets.status()
    }

    /// The values of environment `env` that every request may use, and the rules for the others.
    fn run_secrets(&self, env: Option<&str>) -> (BTreeMap<String, String>, SecretRules) {
        let mut rules = SecretRules::default();
        rules.set_given(self.given_secrets.clone());
        let mut vars = env.map_or_else(BTreeMap::new, |e| self.environment_values(e));
        let limits = self.secrets.limits();
        let limited = |key: &String| {
            limits
                .iter()
                .any(|l| Some(l.environment.as_str()) == env && l.key == *key)
        };
        let mut stored = env.map_or_else(BTreeMap::new, |e| self.secrets.get(e));
        // What this environment may send anywhere is not held back for another one's limit.
        stored.retain(|key, _| !limited(key));
        let free: Vec<&String> = stored.values().collect();
        for limit in &limits {
            let own = Some(limit.environment.as_str()) == env;
            let value = own.then(|| vars.remove(&limit.key)).flatten();
            if let Some(value) = &value {
                rules.add_own(&limit.key, value, &limit.hosts);
            }
            // A script may have given the variable another value for this session.
            for other in [
                self.secrets.get(&limit.environment).get(&limit.key),
                self.env_overrides
                    .get(&limit.environment)
                    .and_then(|o| o.get(&limit.key)),
            ]
            .into_iter()
            .flatten()
            {
                if value.as_ref() != Some(other) && !free.contains(&other) {
                    rules.add_other(&limit.key, other, &limit.hosts);
                }
            }
        }
        if let (Some(why), Some(env)) = (self.secrets.problem(), env)
            && let Ok(model) = self.environment(env)
        {
            rules.set_unreadable(model.secret_keys.clone(), why);
        }
        (vars, rules)
    }

    /// Agents cannot take a limit away, so they cannot remove a limited secret either.
    fn keep_limit(&self, env: &str, key: &str) -> Result<(), EngineError> {
        self.secrets.refresh();
        if self.is_agent_mode() && !self.secrets.hosts(env, key).is_empty() {
            return Err(EngineError::InvalidArgs(format!(
                "'{key}' is a secret limited to some hosts; only a person can remove it"
            )));
        }
        Ok(())
    }

    /// Keeps cookies in `store` instead of the user's config folder, until another collection
    /// is opened.
    pub fn set_cookie_store(&mut self, store: CookieStore) {
        self.cookies = store;
    }

    /// How long clearing cookies and turning them on or off wait for another process that is
    /// changing them (5 s by default). A user interface wants less.
    pub fn set_cookie_wait(&mut self, wait: std::time::Duration) {
        self.cookie_wait = wait;
    }

    /// The jar requests use now: that of the active environment.
    fn cookie_env(&self) -> &str {
        self.active_env.as_deref().unwrap_or_default()
    }

    /// Every cookie value the session knows, in any environment, as [`Redactor`] takes them.
    fn cookie_values(&self) -> Vec<(String, String)> {
        let mut all = self.seen_cookies.clone();
        all.extend(self.cookies.values());
        cookies::labelled(&all.into_iter().collect::<Vec<_>>())
    }

    /// The cookies and the OAuth 2 tokens APICraft keeps: what an agent's scripts do not get.
    fn unread_values(&self) -> Vec<(String, String)> {
        let mut out = self.cookie_values();
        let stored = self.secrets.all().into_iter();
        out.extend(stored.filter(|(name, _)| name.starts_with("oauth2:")));
        out.extend(oauth::unsaved_values(&self.unsaved_tokens));
        out
    }

    /// Opens the sign-in page of an OAuth 2 login. Without this call a login that needs one
    /// fails; the desktop app and the CLI pass [`system_browser`].
    pub fn set_browser(&mut self, browser: Browser) {
        self.browser = oauth::SessionBrowser(browser);
    }

    /// The browser set with [`Self::set_browser`].
    #[must_use]
    pub fn browser(&self) -> Browser {
        self.browser.0.clone()
    }

    /// The OAuth 2 tokens of the active environment.
    #[must_use]
    pub fn token_store(&self) -> TokenStore {
        let environment = self.active_env.as_deref().unwrap_or_default();
        TokenStore::new(
            self.secrets.clone(),
            environment,
            Arc::clone(&self.unsaved_tokens),
        )
    }

    /// Plans to get an OAuth 2 token for the request at `relative_path`, or for `draft` (unsaved
    /// edits) in its place. The plan can execute on another thread. Scripts do not run.
    ///
    /// # Errors
    /// Fails when the request does not use OAuth 2, and for agents.
    pub fn plan_login(
        &self,
        relative_path: &Path,
        draft: Option<&BruRequest>,
    ) -> Result<LoginPlan, EngineError> {
        if self.is_agent_mode() {
            return Err(EngineError::InvalidArgs(String::from(
                "only a person can sign in with OAuth 2",
            )));
        }
        let plan = self.plan_run(relative_path, draft)?;
        let AuthConfig::OAuth2(oauth) = plan.request.auth.clone() else {
            return Err(EngineError::InvalidArgs(format!(
                "'{}' does not use OAuth 2",
                relative_path.display()
            )));
        };
        Ok(LoginPlan::new(plan, *oauth, self.browser()))
    }

    /// Hides every secret value the session knows.
    #[must_use]
    pub fn redactor(&self) -> Redactor {
        Redactor::new(&self.secret_values())
    }

    /// Hides what must not get into a file of the collection, such as a snapshot: every secret
    /// value, but for short ones, which are also ordinary content.
    fn file_redactor(&self) -> Redactor {
        let mut values = self.secret_values();
        values.retain(|(_, value)| value.chars().count() >= MIN_IN_FILES);
        Redactor::new(&values)
    }

    /// The names of the secrets a snapshot taken now would leave out: those that have a value here,
    /// in the active environment.
    fn known_in_files(&self) -> BTreeSet<String> {
        let env = self.cookie_env();
        let stored = self.secrets.reserved(env, "").into_iter();
        let mut values: Vec<(String, String)> = stored
            .flat_map(|(key, value)| oauth::hidden_values(key, value))
            .collect();
        if let Some(col) = &self.collection {
            values.extend(col.dotenv.clone());
        }
        values.extend(self.given_secrets.iter().cloned());
        let jar = self.cookies.list(env, true).into_iter();
        let jar = jar.map(|cookie| (cookie.name, cookie.value));
        let cookies: Vec<_> = jar.chain(self.seen_cookies.iter().cloned()).collect();
        values.extend(cookies::labelled(&cookies));
        values.extend(oauth::unsaved_values(&self.unsaved_tokens));
        values.extend(self.seen_tokens.iter().cloned());
        values.extend(self.written_secrets());
        let long = |value: &str| value.chars().count() >= MIN_IN_FILES;
        let names = values.into_iter().filter(|(_, value)| long(value));
        names.map(|(name, _)| name).collect()
    }

    /// Compares the response of `report` with `snapshot`.
    fn compare(
        &self,
        relative_path: &Path,
        snapshot: &Snapshot,
        report: &RunReport,
        ignore: &[String],
    ) -> DiffReport {
        verify::diff(
            relative_path,
            snapshot,
            report,
            ignore,
            &self.file_redactor(),
            &self.known_in_files(),
        )
    }

    /// The OAuth 2 client secrets written out in the collection's files.
    fn written_secrets(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.collection
            .iter()
            .flat_map(|col| {
                let requests = col.items.iter().map(|i| &i.request.auth);
                requests
                    .chain(std::iter::once(&col.root_config.auth))
                    .chain(col.folder_configs.values().map(|c| &c.auth))
            })
            .filter_map(|auth| match auth {
                AuthConfig::OAuth2(oauth) => oauth.written_secret(),
                _ => None,
            })
            .map(|secret| (String::from("client_secret"), secret.to_string()))
    }

    /// Keeps a client secret from being written into the collection. One that another program
    /// wrote there may stay.
    fn check_written_secret(&self, path: &Path, request: &BruRequest) -> Result<(), EngineError> {
        let written = |auth: &AuthConfig| match auth {
            AuthConfig::OAuth2(oauth) => oauth.written_secret().map(str::to_string),
            _ => None,
        };
        let now = written(&request.auth);
        let before = self.collection()?.item(path);
        if now.is_none() || before.and_then(|i| written(&i.request.auth)) == now {
            return Ok(());
        }
        Err(EngineError::InvalidArgs(String::from(
            "not saved: the OAuth 2 client secret would be written into the collection. Put it in \
             a secret variable of the environment and use {{its_name}} here",
        )))
    }

    /// Assertions that hold for the response of `report`, for its request file. None names a
    /// cookie value.
    #[must_use]
    pub fn suggest_assertions(&self, report: &RunReport) -> Vec<KeyValue> {
        verify::suggest_assertions(report, &self.file_redactor())
    }

    /// Sets the runtime variable `name` to a secret, which is stored nowhere and hidden like the
    /// secrets of an environment.
    pub fn give_secret(&mut self, name: &str, value: &str) {
        self.runtime_vars
            .insert(name.to_string(), value.to_string());
        self.ledger.runtime_set(name);
        self.given_secrets
            .push((name.to_string(), value.to_string()));
    }

    /// Every secret value the session knows, by name: secret environment values, `.env` and
    /// cookies.
    #[must_use]
    pub fn secret_values(&self) -> Vec<(String, String)> {
        let mut out = self.known_secrets();
        out.extend(self.written_secrets());
        out
    }

    /// [`Self::secret_values`] without those written in request files.
    fn known_secrets(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self.secrets.all();
        if let Some(col) = &self.collection {
            out.extend(col.dotenv.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        out.extend(self.given_secrets.iter().cloned());
        out.extend(self.cookie_values());
        out.extend(oauth::unsaved_values(&self.unsaved_tokens));
        out.extend(self.seen_tokens.iter().cloned());
        out
    }

    /// The transport, shared so a worker thread can send while the session stays with the UI.
    #[must_use]
    pub fn transport(&self) -> Arc<T> {
        Arc::clone(&self.transport)
    }

    #[must_use]
    pub fn active_collection(&self) -> Option<&Collection> {
        self.collection.as_ref()
    }

    #[must_use]
    pub fn active_environment_name(&self) -> Option<&str> {
        self.active_env.as_deref()
    }

    #[must_use]
    pub fn runtime_vars(&self) -> &BTreeMap<String, String> {
        &self.runtime_vars
    }

    #[must_use]
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    fn collection(&self) -> Result<&Collection, EngineError> {
        self.collection
            .as_ref()
            .ok_or(EngineError::NoCollectionOpen)
    }

    fn environment(&self, name: &str) -> Result<&BruEnvironment, EngineError> {
        self.collection()?
            .environments
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| EngineError::EnvironmentNotFound(name.to_string()))
    }

    /// The environment an import or a new environment called `name` would share its file with:
    /// that name, else one that differs only in capitals.
    fn similar_environment(&self, name: &str) -> Option<&BruEnvironment> {
        let environments = &self.collection.as_ref()?.environments;
        let find = |same: fn(&str, &str) -> bool| environments.iter().find(|e| same(&e.name, name));
        find(|a, b| a == b).or_else(|| find(store::same_name))
    }

    /// An empty environment called `name`, not written yet.
    ///
    /// # Errors
    /// Fails when there is a file it would replace.
    fn new_environment(&self, name: &str) -> Result<BruEnvironment, EngineError> {
        let name = file_stem_for(name);
        if self.similar_environment(&name).is_some() || self.environment_file(&name)?.exists() {
            return Err(EngineError::AlreadyExists(name));
        }
        Ok(BruEnvironment {
            name,
            ..BruEnvironment::default()
        })
    }

    fn env_name_or_active(&self, name: Option<String>) -> Result<String, EngineError> {
        name.or_else(|| self.active_env.clone()).ok_or_else(|| {
            EngineError::InvalidArgs(String::from("no environment named and none is active"))
        })
    }

    /// The values of environment `name`: the file's, then secrets, then script changes.
    #[must_use]
    pub fn environment_values(&self, name: &str) -> BTreeMap<String, String> {
        let mut map = self
            .collection
            .as_ref()
            .and_then(|c| c.environments.iter().find(|e| e.name == name))
            .map(BruEnvironment::to_enabled_map)
            .unwrap_or_default();
        map.extend(self.secrets.get(name));
        if let Some(over) = self.env_overrides.get(name) {
            map.extend(over.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        map
    }

    /// The active environment's values (empty with none active).
    #[must_use]
    pub fn active_vars(&self) -> BTreeMap<String, String> {
        self.active_env
            .as_deref()
            .map(|n| self.environment_values(n))
            .unwrap_or_default()
    }

    /// The view of an environment for editors: every variable, secrets included.
    pub fn environment_view(
        &self,
        name: &str,
        reveal: bool,
    ) -> Result<EnvironmentView, EngineError> {
        let env = self.environment(name)?;
        let secrets = self.secrets.get(name);
        let mut vars: Vec<EnvVarView> = env
            .vars
            .iter()
            .filter(|kv| !env.secret_keys.contains(&kv.key))
            .map(|kv| EnvVarView {
                key: kv.key.clone(),
                value: kv.value.clone(),
                enabled: kv.enabled,
                secret: false,
                hosts: Vec::new(),
            })
            .collect();
        for key in &env.secret_keys {
            let value = secrets.get(key).cloned().unwrap_or_default();
            vars.push(EnvVarView {
                key: key.clone(),
                value: if reveal || value.is_empty() {
                    value
                } else {
                    String::from(MASK)
                },
                enabled: true,
                secret: true,
                hosts: self.secrets.hosts(name, key),
            });
        }
        Ok(EnvironmentView {
            name: name.to_string(),
            vars,
        })
    }

    fn reload(&mut self) -> Result<(), EngineError> {
        let root = self.collection()?.root.clone();
        let col = load_collection(&root).map_err(EngineError::Collection)?;
        if let Some(active) = &self.active_env
            && !col.environments.iter().any(|e| &e.name == active)
        {
            self.active_env = None;
        }
        self.forget_missing(&col.environments);
        self.collection = Some(col);
        Ok(())
    }

    /// Forgets what scripts set in the environments that are open and not among `now`.
    fn forget_missing(&mut self, now: &[BruEnvironment]) {
        let open = self.collection.iter().flat_map(|c| &c.environments);
        let gone = open.filter(|e| !now.iter().any(|n| n.name == e.name));
        let gone: Vec<String> = gone.map(|e| e.name.clone()).collect();
        for name in gone {
            self.env_overrides.remove(&name);
            self.ledger.environment_gone(&name);
        }
    }

    fn open(&mut self, path: &Path) -> Result<CommandOutput, EngineError> {
        let col = load_collection(path).map_err(EngineError::Collection)?;
        let output = CommandOutput::CollectionOpened {
            name: col.name.clone(),
            request_count: col.items.len(),
            environment_count: col.environments.len(),
        };
        self.active_env = col.environments.first().map(|e| e.name.clone());
        self.secrets = SecretStore::for_root(&col.root, self.keychain.clone());
        self.unsaved_tokens = oauth::Unsaved::default();
        self.cookies = CookieStore::for_root(&col.root);
        self.runtime_vars.clear();
        self.env_overrides.clear();
        self.ledger = changes::Ledger::default();
        self.collection = Some(col);
        Ok(output)
    }

    /// Hands the events of streams to `sink` as they arrive, in runs that are no agent's. The
    /// stream waits until it returns.
    pub fn set_stream_sink(&mut self, sink: impl Fn(StreamNews) + Send + Sync + 'static) {
        self.live.sink = Some(Arc::new(sink));
    }

    fn live(&self, limits: StreamLimits) -> Live {
        Live {
            limits,
            sink: self.live.sink.clone(),
            ..Live::default()
        }
    }

    /// Plans a run of the request at `relative_path`, or of `draft` (unsaved edits) in its
    /// place. The plan carries everything it needs, so it can execute on another thread.
    pub fn plan_run(
        &self,
        relative_path: &Path,
        draft: Option<&BruRequest>,
    ) -> Result<RunPlan, EngineError> {
        self.secrets.refresh();
        self.plan_as_read(relative_path, draft)
    }

    /// The token kept for the request at `relative_path`, or for `draft` in its place, in the
    /// active environment, as last read.
    #[must_use]
    pub fn token_of(&self, relative_path: &Path, draft: Option<&BruRequest>) -> Option<TokenView> {
        let plan = self.plan_as_read(relative_path, draft).ok()?;
        oauth::kept(&plan)
    }

    /// A plan with the secrets as last read.
    fn plan_as_read(
        &self,
        relative_path: &Path,
        draft: Option<&BruRequest>,
    ) -> Result<RunPlan, EngineError> {
        let col = self.collection()?;
        let request = match (draft, col.item(relative_path)) {
            (Some(d), _) => d.clone(),
            (None, Some(item)) => item.request.clone(),
            (None, None) => {
                return Err(EngineError::RequestNotFound(
                    relative_path.display().to_string(),
                ));
            }
        };
        let configs = col.configs_for(relative_path);
        let scripts = |pick: fn(&apicraft_core::FolderConfig) -> &Option<String>,
                       own: &Option<String>| {
            configs
                .iter()
                .filter_map(|c| pick(c).clone())
                .chain(own.clone())
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
        };
        let env = self.active_env.as_deref();
        let (env_vars, secrets) = self.run_secrets(env);
        Ok(RunPlan {
            path: Some(relative_path.to_path_buf()),
            pre_scripts: scripts(|c| &c.pre_request_script, &request.pre_request_script),
            post_scripts: scripts(|c| &c.post_response_script, &request.post_response_script),
            test_scripts: scripts(|c| &c.tests_script, &request.tests_script),
            request: col.effective_request(relative_path, &request),
            env_vars,
            runtime_vars: self.runtime_vars.clone(),
            dotenv: col.dotenv.clone(),
            base_dir: col.root.clone(),
            guard: self.send_guard()?,
            cookies: self.cookies.clone(),
            cookie_env: self.cookie_env().to_string(),
            secrets,
            tokens: self.token_store(),
            live: self.live(StreamLimits::default()),
            start: self.ledger.start(env, self.active_vars()),
        })
    }

    /// Whether `result` is of a run in the collection that is open.
    #[must_use]
    pub fn is_run_here(&self, result: &RunResult) -> bool {
        self.ledger.is_ours(&result.changes)
    }

    /// Takes in a finished run: the variables its scripts set and its history line. A variable
    /// that a person changed since the run started keeps that value, and the run's log says so.
    /// Of a run in a collection that is no longer open, only the values to hide are kept.
    pub fn apply_run(&mut self, result: &mut RunResult) {
        if !self.is_run_here(result) {
            self.note_secrets(&result.report);
            return;
        }
        let mut ledger = std::mem::take(&mut self.ledger);
        let taken = ledger.take(&result.changes, |name| {
            // Another program may have changed the secrets.
            self.secrets.refresh();
            let known = self.environment(name).is_ok();
            known.then(|| self.environment_values(name))
        });
        self.ledger = ledger;
        self.runtime_vars.extend(taken.runtime);
        if let Some((name, values)) = taken.environment.filter(|(_, set)| !set.is_empty()) {
            self.env_overrides.entry(name).or_default().extend(values);
        }
        result.report.logs.extend(taken.notes);
        self.remember(&result.report);
    }

    /// A person set or removed `key` of environment `name`: what a script set there is over.
    fn note_env_change(&mut self, name: &str, key: &str) {
        if let Some(over) = self.env_overrides.get_mut(name) {
            over.remove(key);
        }
        self.ledger.environment_changed(name, key);
    }

    /// Remembers the cookies and tokens of `report`, to hide them.
    fn note_secrets(&mut self, report: &RunReport) {
        self.seen_cookies.extend(report.cookies.iter().cloned());
        self.seen_tokens.extend(report.tokens.iter().cloned());
    }

    /// Adds a run to the history, without any secret known now: a later change, such as opening
    /// another collection, makes the session forget what to hide. Its path leads back to the
    /// request, so running it again does not need them.
    fn remember(&mut self, report: &RunReport) {
        self.note_secrets(report);
        if self.is_agent_mode() {
            self.finished.push(activity::FinishedRequest::of(report));
        }
        let mut entry = HistoryEntry::of(report);
        let redactor = self.redactor();
        entry.url = redactor.clean(&entry.url);
        entry.name = redactor.clean(&entry.name);
        self.history.insert(0, entry);
        self.history.truncate(HISTORY_LIMIT);
    }

    /// Fails, and puts `request` in the activity log as blocked, when the policy file is broken.
    fn check_policy_file(&mut self, path: &Path, request: &BruRequest) -> Result<(), EngineError> {
        self.send_guard().map(|_| ()).inspect_err(|e| {
            self.finished.push(activity::FinishedRequest::refused(
                path,
                request.method_name(),
                &request.url,
                &e.to_string(),
            ));
        })
    }

    fn run(
        &mut self,
        relative_path: &Path,
        draft: Option<&BruRequest>,
        vars: &BTreeMap<String, String>,
        limits: StreamLimits,
    ) -> Result<RunReport, EngineError> {
        let saved = self.collection()?.item(relative_path);
        if let Some(request) = draft.or(saved.map(|i| &i.request)).cloned() {
            self.check_policy_file(relative_path, &request)?;
        }
        let mut plan = self.plan_run(relative_path, draft)?;
        plan.live.limits = limits;
        plan.runtime_vars
            .extend(vars.iter().map(|(k, v)| (k.clone(), v.clone())));
        // Variables given for this run do not outlive it, unless a script changed them.
        let mut result = plan.execute(self.transport.as_ref());
        self.apply_run(&mut result);
        Ok(result.report)
    }

    /// The `{{variables}}` the request at `relative_path` reads (`.env` values aside), with the
    /// values they would have if it ran now.
    ///
    /// # Errors
    /// Fails when no collection is open or there is no such request.
    pub fn request_variables(&self, relative_path: &Path) -> Result<Vec<RequestVar>, EngineError> {
        let plan = self.plan_run(relative_path, None)?;
        let mut env = plan.env_vars.clone();
        env.extend(plan.secrets.own_values());
        let values = plan.variables(&plan.runtime_vars, &env);
        let text = run::all_variable_text(&plan.request);
        let names = apicraft_core::unresolved_variables(&text, &BTreeMap::new());
        Ok(names
            .into_iter()
            .filter(|n| !n.starts_with("process.env."))
            .map(|name| RequestVar {
                value: values.get(&name).cloned(),
                name,
            })
            .collect())
    }

    fn write_request(&self, abs: &Path, request: &BruRequest) -> Result<(), EngineError> {
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent).map_err(EngineError::Io)?;
        }
        std::fs::write(abs, serialize_bru_request(request)).map_err(EngineError::Io)
    }

    fn relative(&self, abs: &Path) -> Result<PathBuf, EngineError> {
        let root = &self.collection()?.root;
        abs.strip_prefix(root)
            .map(Path::to_path_buf)
            .map_err(|_| EngineError::InvalidPath(abs.display().to_string()))
    }

    /// The file of environment `name`: the one it was read from, else the one it will get.
    fn environment_file(&self, name: &str) -> Result<PathBuf, EngineError> {
        let stem = match self.environment(name) {
            Ok(known) => known.name.clone(),
            Err(_) => file_stem_for(name),
        };
        safe_join(
            &self.collection()?.root.join("environments"),
            Path::new(&format!("{stem}.bru")),
        )
    }

    /// Reads the environments again and keeps other sessions from changing them for as long as the
    /// returned lock lives, so that a change is made to what is there now.
    fn lock_environments(&mut self) -> Result<Option<std::fs::File>, EngineError> {
        let root = self.collection()?.root.clone();
        let lock = self.secrets.lock_environments()?;
        let now = apicraft_core::load_environments(&root).map_err(EngineError::Collection)?;
        self.forget_missing(&now);
        if let Some(col) = &mut self.collection {
            col.environments = now;
        }
        self.secrets.refresh();
        Ok(lock)
    }

    fn write_environment(&self, env: &BruEnvironment) -> Result<(), EngineError> {
        let file = self.environment_file(&env.name)?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(EngineError::Io)?;
        }
        std::fs::write(file, serialize_bru_environment(env)).map_err(EngineError::Io)
    }

    /// Runs one command.
    pub fn dispatch(&mut self, command: EngineCommand) -> Result<CommandOutput, EngineError> {
        match command {
            EngineCommand::ListCommands => Ok(CommandOutput::Commands {
                commands: COMMAND_CATALOG.to_vec(),
            }),
            EngineCommand::OpenCollection { path } => self.open(&path),
            EngineCommand::CreateCollection { path, name } => {
                if path.join("bruno.json").exists() {
                    return Err(EngineError::AlreadyExists(path.display().to_string()));
                }
                std::fs::create_dir_all(&path).map_err(EngineError::Io)?;
                let name = name.unwrap_or_else(|| {
                    path.file_name().map_or_else(
                        || String::from("Collection"),
                        |n| n.to_string_lossy().into_owned(),
                    )
                });
                let manifest =
                    serde_json::json!({"version": "1", "name": name, "type": "collection"});
                let text = serde_json::to_string_pretty(&manifest)
                    .map_err(|e| EngineError::Other(e.to_string()))?;
                std::fs::write(path.join("bruno.json"), text).map_err(EngineError::Io)?;
                self.open(&path)
            }
            EngineCommand::ReloadCollection => {
                self.reload()?;
                self.collection_info().map(CommandOutput::Collection)
            }
            EngineCommand::CollectionInfo => self.collection_info().map(CommandOutput::Collection),
            EngineCommand::ListRequests => {
                let col = self.collection()?;
                let requests = col
                    .items
                    .iter()
                    .map(|item| RequestSummary {
                        path: item.relative_path.clone(),
                        method: item.request.method_name().to_string(),
                        name: item.request.meta.name.clone(),
                        url: item.request.url.clone(),
                        seq: item.request.meta.seq,
                    })
                    .collect();
                Ok(CommandOutput::RequestList { requests })
            }
            EngineCommand::RunCollection {
                folder,
                stop_on_failure,
            } => self.run_collection(folder.as_deref(), stop_on_failure),
            EngineCommand::CheckCollection { folder } => self
                .check_collection(folder.as_deref())
                .map(CommandOutput::CollectionCheck),
            EngineCommand::CreateFolder { path } => {
                let abs = safe_join(&self.collection()?.root, &path)?;
                std::fs::create_dir_all(&abs).map_err(EngineError::Io)?;
                self.reload()?;
                Ok(CommandOutput::Written { path })
            }
            EngineCommand::ListEnvironments => {
                let col = self.collection()?;
                Ok(CommandOutput::EnvironmentList {
                    environments: col.environments.iter().map(|e| e.name.clone()).collect(),
                    active: self.active_env.clone(),
                })
            }
            EngineCommand::SelectEnvironment { name } => {
                if let Some(target) = &name {
                    self.environment(target)?;
                }
                self.active_env.clone_from(&name);
                Ok(CommandOutput::EnvironmentSelected { name })
            }
            EngineCommand::GetEnvironment { name, reveal } => {
                if reveal && self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "agents cannot reveal secret values",
                    )));
                }
                let name = self.env_name_or_active(name)?;
                self.secrets.refresh();
                self.environment_view(&name, reveal)
                    .map(CommandOutput::Environment)
            }
            EngineCommand::CreateEnvironment { name } => {
                if name.trim().is_empty() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "empty environment name",
                    )));
                }
                let _lock = self.lock_environments()?;
                let env = self.new_environment(&name)?;
                self.write_environment(&env)?;
                self.reload()?;
                if self.active_env.is_none() {
                    self.active_env = Some(env.name.clone());
                }
                Ok(CommandOutput::Written {
                    path: PathBuf::from("environments").join(format!("{}.bru", env.name)),
                })
            }
            EngineCommand::SetEnvVar {
                env,
                key,
                value,
                secret,
            } => {
                let name = self.env_name_or_active(env)?;
                let _lock = self.lock_environments()?;
                let mut model = self.environment(&name)?.clone();
                if key.trim().is_empty() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "empty variable name",
                    )));
                }
                if key.starts_with(oauth::PREFIX) {
                    return Err(EngineError::InvalidArgs(format!(
                        "variable names cannot start with {}",
                        oauth::PREFIX
                    )));
                }
                if secret {
                    self.note_chosen(&[(key.clone(), value.clone())]);
                    self.secrets.set(&name, &key, &value)?;
                    model.vars.retain(|kv| kv.key != key);
                    if !model.secret_keys.contains(&key) {
                        model.secret_keys.push(key.clone());
                    }
                } else {
                    self.keep_limit(&name, &key)?;
                    if model.secret_keys.contains(&key) {
                        model.secret_keys.retain(|k| k != &key);
                        self.secrets.remove(&name, &key)?;
                    }
                    match model.vars.iter_mut().find(|kv| kv.key == key) {
                        Some(kv) => {
                            kv.value.clone_from(&value);
                            kv.enabled = true;
                        }
                        None => model.vars.push(KeyValue::new(&key, &value, true)),
                    }
                }
                self.note_env_change(&name, &key);
                self.write_environment(&model)?;
                self.reload()?;
                self.environment_view(&name, false)
                    .map(CommandOutput::Environment)
            }
            EngineCommand::RemoveEnvVar { env, key } => {
                let name = self.env_name_or_active(env)?;
                let _lock = self.lock_environments()?;
                self.keep_limit(&name, &key)?;
                let mut model = self.environment(&name)?.clone();
                model.vars.retain(|kv| kv.key != key);
                if model.secret_keys.contains(&key) {
                    model.secret_keys.retain(|k| k != &key);
                    self.secrets.remove(&name, &key)?;
                }
                self.write_environment(&model)?;
                self.note_env_change(&name, &key);
                self.reload()?;
                self.environment_view(&name, false)
                    .map(CommandOutput::Environment)
            }
            EngineCommand::LimitSecret { env, key, hosts } => {
                if self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "only a person can change where a secret may be sent",
                    )));
                }
                let name = self.env_name_or_active(env)?;
                if !self.environment(&name)?.secret_keys.contains(&key) {
                    return Err(EngineError::InvalidArgs(format!(
                        "'{key}' is not a secret of environment '{name}'"
                    )));
                }
                self.secrets
                    .limit(&name, &key, &limits::parse_hosts(&hosts)?)?;
                self.environment_view(&name, false)
                    .map(CommandOutput::Environment)
            }
            EngineCommand::SecretStatus => {
                self.collection()?;
                self.secrets.refresh();
                Ok(CommandOutput::Secrets(self.secrets.status()))
            }
            EngineCommand::ResetSecrets => {
                if self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "only a person can start again with new secrets",
                    )));
                }
                self.collection()?;
                self.secrets.reset()?;
                Ok(CommandOutput::Secrets(self.secrets.status()))
            }
            EngineCommand::OAuthLogin { relative_path } => {
                let plan = self.plan_login(&relative_path, None)?;
                let token = plan
                    .execute(self.transport.as_ref())
                    .map_err(EngineError::Other)?;
                Ok(CommandOutput::Token(token))
            }
            EngineCommand::OAuthStatus => {
                self.collection()?;
                self.secrets.refresh();
                if let Some(why) = self.secrets.problem() {
                    return Err(EngineError::Other(why));
                }
                Ok(CommandOutput::Tokens {
                    environment: self.active_env.clone(),
                    tokens: self.token_store().list(),
                })
            }
            EngineCommand::OAuthLogout { id, settings } => {
                if self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "only a person can forget an OAuth 2 token",
                    )));
                }
                self.collection()?;
                let id = id.unwrap_or_else(|| apicraft_core::DEFAULT_CREDENTIALS_ID.to_string());
                let tokens = self.token_store();
                tokens.forget(&id, settings.as_deref())?;
                Ok(CommandOutput::Tokens {
                    environment: self.active_env.clone(),
                    tokens: tokens.list(),
                })
            }
            EngineCommand::ListVars => Ok(CommandOutput::Vars {
                vars: self.runtime_vars.clone(),
            }),
            EngineCommand::SetVar { key, value } => {
                self.ledger.runtime_set(&key);
                self.runtime_vars.insert(key, value);
                Ok(CommandOutput::Vars {
                    vars: self.runtime_vars.clone(),
                })
            }
            EngineCommand::ClearVars => {
                self.runtime_vars.clear();
                self.ledger.runtime_cleared();
                Ok(CommandOutput::Done)
            }
            EngineCommand::ListCookies { reveal } => {
                if reveal && self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "agents cannot reveal cookie values",
                    )));
                }
                Ok(CommandOutput::Cookies {
                    enabled: self.cookies.enabled(),
                    environment: self.active_env.clone(),
                    cookies: self.cookies.list(self.cookie_env(), reveal),
                })
            }
            EngineCommand::ClearCookies { domain, name } => {
                // The values stay redacted after the jar has forgotten them.
                self.seen_cookies.extend(self.cookies.values());
                let removed = self.cookies.clear(
                    self.cookie_env(),
                    domain.as_deref(),
                    name.as_deref(),
                    self.cookie_wait,
                )?;
                Ok(CommandOutput::CookiesCleared { removed })
            }
            EngineCommand::EnableCookies { enabled } => {
                if self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "only a person can turn cookies on or off",
                    )));
                }
                self.cookies.set_enabled(enabled, self.cookie_wait)?;
                Ok(CommandOutput::Cookies {
                    enabled,
                    environment: self.active_env.clone(),
                    cookies: self.cookies.list(self.cookie_env(), false),
                })
            }
            EngineCommand::GetRequest { relative_path } => {
                let item = self.collection()?.item(&relative_path).ok_or_else(|| {
                    EngineError::RequestNotFound(relative_path.display().to_string())
                })?;
                Ok(CommandOutput::RequestDetails {
                    path: relative_path,
                    request: Box::new(item.request.clone()),
                })
            }
            EngineCommand::CreateRequest {
                folder,
                name,
                method,
                url,
            } => {
                let col = self.collection()?;
                let folder = folder.unwrap_or_default();
                let dir = safe_join(&col.root, &folder)?;
                let seq = col
                    .items
                    .iter()
                    .filter(|i| i.relative_path.parent() == Some(folder.as_path()))
                    .map(|i| i.request.meta.seq)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let mut request = BruRequest {
                    method: method.unwrap_or(HttpMethod::Get),
                    url: url.unwrap_or_default(),
                    ..BruRequest::default()
                };
                request.meta.name = if name.trim().is_empty() {
                    String::from("New Request")
                } else {
                    name.trim().to_string()
                };
                request.meta.seq = seq;
                let abs = store::free_file(&dir, &file_stem_for(&request.meta.name));
                self.write_request(&abs, &request)?;
                let path = self.relative(&abs)?;
                self.reload()?;
                Ok(CommandOutput::Written { path })
            }
            EngineCommand::SaveRequest {
                relative_path,
                request,
            } => {
                let abs = safe_join(&self.collection()?.root, &relative_path)?;
                if abs.extension().and_then(|e| e.to_str()) != Some("bru") {
                    return Err(EngineError::InvalidPath(
                        relative_path.display().to_string(),
                    ));
                }
                self.check_written_secret(&relative_path, &request)?;
                self.write_request(&abs, &request)?;
                self.reload()?;
                Ok(CommandOutput::Written {
                    path: relative_path,
                })
            }
            EngineCommand::RenameRequest {
                relative_path,
                name,
            } => {
                let col = self.collection()?;
                let item = col.item(&relative_path).ok_or_else(|| {
                    EngineError::RequestNotFound(relative_path.display().to_string())
                })?;
                let mut request = item.request.clone();
                request.meta.name = name.trim().to_string();
                let old_abs = item.absolute_path.clone();
                let dir = old_abs.parent().map(Path::to_path_buf).unwrap_or_default();
                let wanted = dir.join(format!("{}.bru", file_stem_for(&name)));
                let new_abs = if wanted == old_abs {
                    wanted
                } else {
                    store::free_file(&dir, &file_stem_for(&name))
                };
                self.write_request(&new_abs, &request)?;
                if new_abs != old_abs {
                    std::fs::remove_file(&old_abs).map_err(EngineError::Io)?;
                }
                let to = self.relative(&new_abs)?;
                self.reload()?;
                Ok(CommandOutput::Renamed {
                    from: relative_path,
                    to,
                })
            }
            EngineCommand::MoveRequest {
                relative_path,
                folder,
            } => {
                let col = self.collection()?;
                let item = col.item(&relative_path).ok_or_else(|| {
                    EngineError::RequestNotFound(relative_path.display().to_string())
                })?;
                let target_dir = safe_join(&col.root, &folder)?;
                // `safe_join` rebuilt the path from normal components, so this strip cannot fail;
                // it normalises `./sub` and mixed separators before comparing with the folder list.
                let target_rel = target_dir
                    .strip_prefix(&col.root)
                    .map(Path::to_path_buf)
                    .map_err(|_| EngineError::InvalidPath(folder.display().to_string()))?;
                if !(target_rel.as_os_str().is_empty() || col.folders.contains(&target_rel)) {
                    return Err(EngineError::InvalidArgs(format!(
                        "folder not found: '{}'",
                        folder.display()
                    )));
                }
                let current = item.relative_path.parent().unwrap_or_else(|| Path::new(""));
                if current == target_rel {
                    return Ok(CommandOutput::Moved {
                        from: relative_path.clone(),
                        to: relative_path,
                    });
                }
                let old_abs = item.absolute_path.clone();
                let stem = old_abs
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| EngineError::InvalidPath(relative_path.display().to_string()))?
                    .to_string();
                let new_abs = store::free_file(&target_dir, &stem);
                std::fs::rename(&old_abs, &new_abs).map_err(EngineError::Io)?;
                let to = self.relative(&new_abs)?;
                self.reload()?;
                Ok(CommandOutput::Moved {
                    from: relative_path,
                    to,
                })
            }
            EngineCommand::DuplicateRequest { relative_path } => {
                let col = self.collection()?;
                let item = col.item(&relative_path).ok_or_else(|| {
                    EngineError::RequestNotFound(relative_path.display().to_string())
                })?;
                let mut request = item.request.clone();
                request.meta.name = format!("{} copy", request.meta.name);
                request.meta.seq += 1;
                let dir = item
                    .absolute_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                let abs = store::free_file(&dir, &file_stem_for(&request.meta.name));
                self.write_request(&abs, &request)?;
                let path = self.relative(&abs)?;
                self.reload()?;
                Ok(CommandOutput::Written { path })
            }
            EngineCommand::DeleteRequest { relative_path } => {
                let item = self.collection()?.item(&relative_path).ok_or_else(|| {
                    EngineError::RequestNotFound(relative_path.display().to_string())
                })?;
                std::fs::remove_file(&item.absolute_path).map_err(EngineError::Io)?;
                self.reload()?;
                Ok(CommandOutput::Deleted {
                    path: relative_path,
                })
            }
            EngineCommand::RunRequest {
                relative_path,
                draft,
                vars,
                limits,
            } => self
                .run(&relative_path, draft.as_deref(), &vars, limits)
                .map(|r| CommandOutput::Response(Box::new(r))),
            EngineCommand::Import {
                files,
                folder,
                environment,
                overwrite,
            } => self
                .import(&files, &folder, environment, overwrite)
                .map(CommandOutput::Imported),
            EngineCommand::ImportOpenApi {
                file,
                folder,
                environment,
                overwrite,
            } => self
                .import(&[file], &folder, environment, overwrite)
                .map(CommandOutput::Imported),
            EngineCommand::SnapshotRequest {
                relative_path,
                ignore,
            } => {
                let report = self.run(
                    &relative_path,
                    None,
                    &BTreeMap::new(),
                    StreamLimits::default(),
                )?;
                self.save_snapshot(&relative_path, &report, ignore)
            }
            EngineCommand::DiffRequest {
                relative_path,
                ignore,
            } => self
                .diff_request(&relative_path, &ignore)
                .map(CommandOutput::Diff),
            EngineCommand::DiffCollection { folder } => {
                let root = self.collection()?.root.clone();
                let mut entries = Vec::new();
                let mut missing = Vec::new();
                for path in self.runner_paths(folder.as_deref())? {
                    if verify::load_snapshot(&root, &path)?.is_some() {
                        entries.push(self.diff_request(&path, &[])?);
                    } else {
                        missing.push(path);
                    }
                }
                let matched = entries.iter().filter(|e| e.matches).count();
                Ok(CommandOutput::CollectionDiff {
                    changed: entries.len() - matched,
                    matched,
                    entries,
                    missing,
                })
            }
            EngineCommand::SuggestAssertions {
                relative_path,
                save,
            } => {
                let report = self.run(
                    &relative_path,
                    None,
                    &BTreeMap::new(),
                    StreamLimits::default(),
                )?;
                if report.response.is_none() {
                    return Err(EngineError::Other(format!(
                        "no response to learn from: {}",
                        report
                            .error
                            .as_deref()
                            .unwrap_or("the request was not sent")
                    )));
                }
                let assertions = self.suggest_assertions(&report);
                if save {
                    // The file may have been edited while the request ran.
                    self.reload()?;
                    let item = self.collection()?.item(&relative_path).ok_or_else(|| {
                        EngineError::RequestNotFound(relative_path.display().to_string())
                    })?;
                    let mut request = item.request.clone();
                    let abs = item.absolute_path.clone();
                    for kv in &assertions {
                        if !request.assertions.iter().any(|a| a.key == kv.key) {
                            request.assertions.push(kv.clone());
                        }
                    }
                    self.write_request(&abs, &request)?;
                    self.reload()?;
                }
                Ok(CommandOutput::Assertions {
                    assertions,
                    saved: save,
                })
            }
            EngineCommand::RequestVars { relative_path } => Ok(CommandOutput::RequestVars {
                variables: self.request_variables(&relative_path)?,
                path: relative_path,
            }),
            EngineCommand::RunFile { path, vars, limits } => {
                let raw = std::fs::read_to_string(&path).map_err(EngineError::Io)?;
                let request = parse_bru_request(&raw).map_err(EngineError::Parse)?;
                self.check_policy_file(&path, &request)?;
                self.secrets.refresh();
                let (_, secrets) = self.run_secrets(None);
                let plan = RunPlan {
                    path: Some(path.clone()),
                    pre_scripts: request.pre_request_script.iter().cloned().collect(),
                    post_scripts: request.post_response_script.iter().cloned().collect(),
                    test_scripts: request.tests_script.iter().cloned().collect(),
                    request,
                    env_vars: vars,
                    runtime_vars: self.runtime_vars.clone(),
                    dotenv: BTreeMap::new(),
                    base_dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
                    guard: self.send_guard()?,
                    cookies: self.cookies.clone(),
                    cookie_env: self.cookie_env().to_string(),
                    secrets,
                    tokens: self.token_store(),
                    live: self.live(limits),
                    start: self.ledger.start(None, BTreeMap::new()),
                };
                let mut result = plan.execute(self.transport.as_ref());
                self.apply_run(&mut result);
                Ok(CommandOutput::Response(Box::new(result.report)))
            }
            EngineCommand::ExportCurl {
                relative_path,
                draft,
            } => {
                let plan = self.plan_run(&relative_path, draft.as_deref())?;
                let prepared = plan.prepared()?;
                let prepared = if self.is_agent_mode() {
                    run::without_cookies(prepared)
                } else {
                    prepared
                };
                Ok(CommandOutput::Curl {
                    command: prepared.to_curl(),
                })
            }
            EngineCommand::ListHistory => Ok(CommandOutput::History {
                entries: self.history.clone(),
            }),
            EngineCommand::AgentPolicy => {
                let root = self.collection.as_ref().map(|c| c.root.clone());
                let policy = match &root {
                    Some(r) => Policy::load(r)?,
                    None => Policy::default(),
                };
                let file = root.map(|r| r.join(POLICY_FILE));
                Ok(CommandOutput::AgentPolicy {
                    exists: file.as_ref().is_some_and(|f| f.exists()),
                    file,
                    agent_mode: self.is_agent_mode(),
                    environment: self.active_env.clone(),
                    policy: policy.for_env(self.active_env.as_deref()),
                })
            }
            EngineCommand::AgentActivity { limit } => Ok(CommandOutput::Activity {
                entries: self.agent_dir()?.activity(limit),
            }),
            EngineCommand::CompareRuns { id } => {
                // An agent reads the responses of the collection it works in alone.
                let only = if self.is_agent_mode() {
                    Some(self.collection()?.root.clone())
                } else {
                    None
                };
                self.agent_dir()?
                    .compare(&id, only.as_deref())
                    .map(|c| CommandOutput::RunComparison(Box::new(c)))
            }
            EngineCommand::ListApprovals => {
                let mut approvals = self.agent_dir()?.pending()?;
                if self.is_agent_mode() {
                    // A message shows a person what another agent put into it, secrets with it
                    // that this session does not know and could not hide.
                    for approval in &mut approvals {
                        approval.messages.clear();
                    }
                }
                Ok(CommandOutput::Approvals { approvals })
            }
            EngineCommand::DecideApproval {
                id,
                approve,
                reason,
            } => {
                if self.is_agent_mode() {
                    return Err(EngineError::InvalidArgs(String::from(
                        "only a person can answer approvals (APICraft's Agent panel or apicraft-cli)",
                    )));
                }
                self.agent_dir()?
                    .decide(&id, approve, reason)
                    .map(CommandOutput::Approval)
            }
        }
    }

    /// Runs the request at `relative_path` and compares the response with its snapshot.
    fn diff_request(
        &mut self,
        relative_path: &Path,
        ignore: &[String],
    ) -> Result<DiffReport, EngineError> {
        let root = self.collection()?.root.clone();
        let Some(snapshot) = verify::load_snapshot(&root, relative_path)? else {
            return Ok(DiffReport::missing(relative_path));
        };
        let report = self.run(
            relative_path,
            None,
            &BTreeMap::new(),
            StreamLimits::default(),
        )?;
        Ok(self.compare(relative_path, &snapshot, &report, ignore))
    }

    /// Saves the response of `report` as the snapshot of the request at `relative_path`.
    ///
    /// # Errors
    /// Fails when the run got no response or the file cannot be written.
    pub fn save_snapshot(
        &self,
        relative_path: &Path,
        report: &RunReport,
        ignore: Vec<String>,
    ) -> Result<CommandOutput, EngineError> {
        let root = self.collection()?.root.clone();
        // A new snapshot keeps the ignore list of the one it replaces unless given one.
        let ignore = match verify::load_snapshot(&root, relative_path) {
            Ok(Some(old)) if ignore.is_empty() => old.ignore,
            _ => ignore,
        };
        let snapshot = verify::snapshot_of(relative_path, report, ignore, &self.file_redactor())?;
        let file = verify::save_snapshot(&root, &snapshot)?;
        Ok(CommandOutput::SnapshotSaved {
            file: self.relative(&file)?,
            status: snapshot.status,
            ignore: snapshot.ignore,
        })
    }

    /// Compares the response of `report` with the snapshot of the request at `relative_path`,
    /// without sending anything.
    ///
    /// # Errors
    /// Fails when the snapshot cannot be read.
    pub fn compare_with_snapshot(
        &self,
        relative_path: &Path,
        report: &RunReport,
    ) -> Result<DiffReport, EngineError> {
        let root = self.collection()?.root.clone();
        Ok(match verify::load_snapshot(&root, relative_path)? {
            Some(snapshot) => self.compare(relative_path, &snapshot, report, &[]),
            None => DiffReport::missing(relative_path),
        })
    }

    fn collection_info(&self) -> Result<CollectionInfo, EngineError> {
        let col = self.collection()?;
        Ok(CollectionInfo {
            name: col.name.clone(),
            root: col.root.clone(),
            request_count: col.items.len(),
            environment_count: col.environments.len(),
            folders: col.folders.clone(),
            active_environment: self.active_env.clone(),
        })
    }

    /// The requests a collection run visits, in order: all of them, or those under `folder`.
    ///
    /// # Errors
    /// Fails when no collection is open.
    pub fn runner_paths(&self, folder: Option<&Path>) -> Result<Vec<PathBuf>, EngineError> {
        Ok(self
            .collection()?
            .items
            .iter()
            .filter(|i| folder.is_none_or(|f| i.relative_path.starts_with(f)))
            .map(|i| i.relative_path.clone())
            .collect())
    }

    fn run_collection(
        &mut self,
        folder: Option<&Path>,
        stop_on_failure: bool,
    ) -> Result<CommandOutput, EngineError> {
        let started = std::time::Instant::now();
        let paths = self.runner_paths(folder)?;
        let mut report = RunnerReport::default();
        for path in paths {
            let run = self.run(&path, None, &BTreeMap::new(), StreamLimits::default())?;
            let entry = RunnerEntry::from_report(path, &run);
            let failed = !entry.passed;
            report.record(entry);
            if failed && stop_on_failure {
                report.stopped_early = true;
                break;
            }
        }
        report.duration_ms = started.elapsed().as_millis();
        Ok(CommandOutput::CollectionRun(report))
    }
}

#[cfg(test)]
mod activity_tests;
#[cfg(test)]
mod cookie_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod limit_tests;
#[cfg(test)]
mod overlap_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod socket_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
