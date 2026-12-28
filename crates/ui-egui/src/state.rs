//! The workbench's state, free of drawing code so it can be tested without a window. Every change
//! to files or to the session goes through an engine command.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use apicraft_core::{BruRequest, HttpMethod};
use apicraft_engine::{
    ActivityEntry, Approval, CommandOutput, CookieView, DiffReport, EngineCommand, EngineError,
    EngineSession, EnvPolicy, EnvironmentView, ImportReport, Live, RunComparison, RunReport,
    RunResult, RunnerEntry, RunnerReport,
};

use crate::live::{self, LiveRun};
use crate::prefs::UiPrefs;

/// The sections of the request editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestSection {
    #[default]
    Params,
    Body,
    Headers,
    Auth,
    Vars,
    Script,
    Assert,
    Tests,
    Docs,
}

impl RequestSection {
    pub const ALL: [Self; 9] = [
        Self::Params,
        Self::Body,
        Self::Headers,
        Self::Auth,
        Self::Vars,
        Self::Script,
        Self::Assert,
        Self::Tests,
        Self::Docs,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Params => "Params",
            Self::Body => "Body",
            Self::Headers => "Headers",
            Self::Auth => "Auth",
            Self::Vars => "Vars",
            Self::Script => "Script",
            Self::Assert => "Assert",
            Self::Tests => "Tests",
            Self::Docs => "Docs",
        }
    }
}

/// The sections of the response viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResponseSection {
    #[default]
    Body,
    /// The events of a stream; only shown for one.
    Events,
    Headers,
    Checks,
    Timeline,
}

impl ResponseSection {
    pub const ALL: [Self; 5] = [
        Self::Events,
        Self::Body,
        Self::Headers,
        Self::Checks,
        Self::Timeline,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Body => "Body",
            Self::Events => "Events",
            Self::Headers => "Headers",
            Self::Checks => "Checks",
            Self::Timeline => "Timeline",
        }
    }
}

/// One open request: the saved copy, the edits, and the last response.
#[derive(Debug, Clone)]
pub struct RequestTab {
    pub path: PathBuf,
    pub saved: BruRequest,
    pub draft: BruRequest,
    pub report: Option<RunReport>,
    pub running: bool,
    pub section: RequestSection,
    pub response_section: ResponseSection,
    /// A run id: answers of older runs of this tab are dropped.
    pub run_ticket: u64,
    /// The run under way or the last one, to stop it and to follow its stream.
    pub live: LiveRun,
    /// What the person writes to send on the open WebSocket.
    pub message: String,
}

impl RequestTab {
    #[must_use]
    pub fn new(path: PathBuf, request: BruRequest) -> Self {
        Self {
            path,
            saved: request.clone(),
            draft: request,
            report: None,
            running: false,
            section: RequestSection::default(),
            response_section: ResponseSection::default(),
            run_ticket: 0,
            live: LiveRun::default(),
            message: String::new(),
        }
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.saved != self.draft
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.draft.meta.name
    }
}

/// The kind of a notice in the status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Good,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub text: String,
}

/// A dialog the workbench shows over its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    NewRequest {
        folder: PathBuf,
        name: String,
        method: HttpMethod,
        url: String,
    },
    NewFolder {
        parent: PathBuf,
        name: String,
    },
    Rename {
        path: PathBuf,
        name: String,
    },
    ConfirmDelete {
        path: PathBuf,
    },
    Environments {
        selected: Option<String>,
        new_env: String,
        new_key: String,
        new_value: String,
        new_secret: bool,
        /// The secret whose hosts are being edited, and the text so far.
        limit: Option<(String, String)>,
    },
    Runner,
    History,
    /// The cookies of the active environment.
    Cookies {
        /// Show the values.
        reveal: bool,
        enabled: bool,
        cookies: Vec<CookieView>,
    },
    /// The open response compared with its request's snapshot.
    Diff(DiffReport),
    /// What an import brought in and what it left out.
    Imported(Box<ImportReport>),
    /// Agent approvals, policy and activity.
    Agent {
        /// The reason a denial gives the agent.
        reason: String,
    },
    About,
}

impl Dialog {
    pub fn new_request(folder: PathBuf) -> Self {
        Self::NewRequest {
            folder,
            name: String::new(),
            method: HttpMethod::Get,
            url: String::new(),
        }
    }
}

/// A run handed to a worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTicket {
    pub path: PathBuf,
    pub ticket: u64,
}

/// The whole workbench.
#[derive(Debug, Default)]
pub struct Workbench {
    pub session: EngineSession,
    pub tabs: Vec<RequestTab>,
    pub active_tab: Option<usize>,
    pub collapsed: BTreeSet<PathBuf>,
    pub filter: String,
    pub notice: Option<Notice>,
    pub dialog: Option<Dialog>,
    pub runner: Option<RunnerReport>,
    /// What the workbench remembers between launches; the app loads and saves it.
    pub prefs: UiPrefs,
    /// What the start screen's path field holds.
    pub open_path: String,
    /// Whether the response pane got its first width from the window's real size.
    pub response_sized: bool,
    /// The requests of the collection run still to go.
    pub runner_queue: VecDeque<PathBuf>,
    /// Whether a request of the collection run is on the worker thread.
    pub runner_busy: bool,
    pub runner_total: usize,
    pub runner_started: Option<std::time::Instant>,
    /// Set by the title bar's command-palette button; the app opens the palette and clears it.
    pub palette_requested: bool,
    /// What agents driving APICraft (over MCP) are doing and waiting for.
    pub agents: AgentWatch,
    /// The OAuth 2 login under way.
    pub login: Option<crate::login::Login>,
    next_ticket: u64,
    /// Runs from before this ticket belong to a collection that is closed.
    first_ticket: u64,
    /// The request of the collection run on the worker thread.
    runner_live: Option<Live>,
}

/// How often the workbench reads the agent folder.
pub const AGENT_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// What agents are doing, read from the agent folder about once a second: the MCP server runs
/// in the agent's own process and talks to the workbench only through those files.
#[derive(Debug, Default)]
pub struct AgentWatch {
    pub approvals: Vec<Approval>,
    pub activity: Vec<ActivityEntry>,
    /// The comparison of two runs shown in place of the activity.
    pub comparison: Option<RunComparison>,
    /// Whether the open collection has a policy file, and its rules for the active environment.
    pub policy: Option<(bool, EnvPolicy)>,
    last_poll: Option<std::time::Instant>,
    /// Approvals already announced.
    seen: BTreeSet<String>,
}

impl Workbench {
    #[must_use]
    pub fn new() -> Self {
        let mut wb = Self::default();
        // The window stands still meanwhile, so report a busy cookie file instead of waiting.
        wb.session
            .set_cookie_wait(std::time::Duration::from_millis(200));
        wb
    }

    pub fn say(&mut self, kind: NoticeKind, text: impl Into<String>) {
        self.notice = Some(Notice {
            kind,
            text: text.into(),
        });
    }

    fn fail(&mut self, err: &EngineError) {
        self.say(NoticeKind::Bad, err.to_string());
    }

    /// Runs `command`, reporting an error in the status bar.
    pub fn exec(&mut self, command: EngineCommand) -> Option<CommandOutput> {
        match self.session.dispatch(command) {
            Ok(out) => Some(out),
            Err(e) => {
                self.fail(&e);
                None
            }
        }
    }

    /// Reads approvals, activity and the policy when [`AGENT_POLL`] has passed. A new approval
    /// opens the Agent dialog (unless another dialog is open) and posts a notice.
    pub fn poll_agents(&mut self, now: std::time::Instant) {
        if self
            .agents
            .last_poll
            .is_some_and(|t| now.duration_since(t) < AGENT_POLL)
        {
            return;
        }
        self.agents.last_poll = Some(now);
        // Runs, the CLI and agents change the jar while its dialog is open.
        if let Some(Dialog::Cookies { reveal, .. }) = &self.dialog {
            self.show_cookies(*reveal);
        }
        if let Ok(CommandOutput::Approvals { approvals }) =
            self.session.dispatch(EngineCommand::ListApprovals)
        {
            self.agents.approvals = approvals;
        }
        if let Ok(CommandOutput::Activity { entries }) = self
            .session
            .dispatch(EngineCommand::AgentActivity { limit: 40 })
        {
            self.agents.activity = entries;
        }
        self.agents.policy = match self.session.dispatch(EngineCommand::AgentPolicy) {
            Ok(CommandOutput::AgentPolicy { exists, policy, .. }) if self.has_collection() => {
                Some((exists, policy))
            }
            _ => None,
        };
        let fresh: Vec<Approval> = self
            .agents
            .approvals
            .iter()
            .filter(|a| !self.agents.seen.contains(&a.id))
            .cloned()
            .collect();
        for a in &fresh {
            self.agents.seen.insert(a.id.clone());
        }
        if let Some(first) = fresh.first() {
            self.say(
                NoticeKind::Info,
                format!(
                    "An agent is waiting for approval: {} {}",
                    first.method, first.url
                ),
            );
            if self.dialog.is_none() {
                self.dialog = Some(Dialog::Agent {
                    reason: String::new(),
                });
            }
        }
    }

    /// Shows how the response of the agent request `id` differs from the previous run.
    pub fn compare_runs(&mut self, id: &str) {
        if let Some(CommandOutput::RunComparison(c)) =
            self.exec(EngineCommand::CompareRuns { id: id.to_string() })
        {
            self.agents.comparison = Some(*c);
        }
    }

    /// Answers an agent's approval request and reads the agent folder again.
    pub fn decide_approval(&mut self, id: &str, approve: bool, reason: Option<String>) {
        let decided = self.exec(EngineCommand::DecideApproval {
            id: id.to_string(),
            approve,
            reason,
        });
        if let Some(CommandOutput::Approval(a)) = decided {
            let verb = if approve { "Approved" } else { "Denied" };
            self.say(NoticeKind::Good, format!("{verb} {} {}", a.method, a.url));
        }
        self.agents.last_poll = None;
        self.poll_agents(std::time::Instant::now());
    }

    #[must_use]
    pub fn has_collection(&self) -> bool {
        self.session.active_collection().is_some()
    }

    pub fn open_collection(&mut self, path: PathBuf) -> bool {
        let Some(CommandOutput::CollectionOpened {
            name,
            request_count,
            ..
        }) = self.exec(EngineCommand::OpenCollection { path: path.clone() })
        else {
            return false;
        };
        if let Some(login) = self.login.take() {
            login.cancel();
        }
        self.stop_runs();
        self.tabs.clear();
        self.active_tab = None;
        self.runner = None;
        self.first_ticket = self.next_ticket + 1;
        self.collapsed.clear();
        // A relative path only reopens from the folder the app was started in.
        let remembered = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
        self.prefs.remember_recent(&remembered);
        self.say(
            NoticeKind::Info,
            format!("Opened {name} · {request_count} requests"),
        );
        self.warn_about_secrets();
        if let Some(first) = self
            .session
            .active_collection()
            .and_then(|c| c.items.first())
            .map(|i| i.relative_path.clone())
        {
            self.open_request(&first);
        }
        true
    }

    /// Posts a notice when the secrets are in a plain file or cannot be read.
    fn warn_about_secrets(&mut self) {
        let status = self.session.secret_status();
        if status.warning {
            self.say(NoticeKind::Bad, status.message);
        }
    }

    /// Stores a variable of environment `env`. Says so when a secret ends up in a plain file.
    pub fn set_env_var(&mut self, env: &str, key: &str, value: &str, secret: bool) -> bool {
        let warned = self.session.secret_status().warning;
        let done = self
            .exec(EngineCommand::SetEnvVar {
                env: Some(env.to_string()),
                key: key.to_string(),
                value: value.to_string(),
                secret,
            })
            .is_some();
        if done && !warned {
            self.warn_about_secrets();
        }
        done
    }

    pub fn create_collection(&mut self, path: PathBuf) -> bool {
        if self
            .exec(EngineCommand::CreateCollection {
                path: path.clone(),
                name: None,
            })
            .is_none()
        {
            return false;
        }
        self.open_collection(path)
    }

    /// The open tab's path and its last response, if it got one.
    fn active_response(&mut self) -> Option<(PathBuf, RunReport)> {
        let found = self
            .active()
            .and_then(|t| t.report.clone().map(|r| (t.path.clone(), r)))
            .filter(|(_, r)| r.response.is_some());
        if found.is_none() {
            self.say(
                NoticeKind::Bad,
                "Send the request first: there is no response yet",
            );
        }
        found
    }

    /// Whether the open tab shows a response.
    #[must_use]
    pub fn has_response(&self) -> bool {
        self.active()
            .is_some_and(|t| t.report.as_ref().is_some_and(|r| r.response.is_some()))
    }

    /// Saves the open response as its request's snapshot.
    pub fn snapshot_active(&mut self) {
        let Some((path, report)) = self.active_response() else {
            return;
        };
        match self.session.save_snapshot(&path, &report, Vec::new()) {
            Ok(CommandOutput::SnapshotSaved { file, .. }) => {
                self.say(
                    NoticeKind::Good,
                    format!("Saved snapshot {}", file.display()),
                );
            }
            Ok(_) => {}
            Err(e) => self.fail(&e),
        }
    }

    /// Compares the open response with its request's snapshot and shows the result.
    pub fn diff_active(&mut self) {
        let Some((path, report)) = self.active_response() else {
            return;
        };
        match self.session.compare_with_snapshot(&path, &report) {
            Ok(diff) => self.dialog = Some(Dialog::Diff(diff)),
            Err(e) => self.fail(&e),
        }
    }

    /// Adds assertions that hold for the open response to the request's draft (not saved).
    pub fn suggest_active(&mut self) {
        let Some((_, report)) = self.active_response() else {
            return;
        };
        let suggested = self.session.suggest_assertions(&report);
        let Some(tab) = self.active_mut() else {
            return;
        };
        let before = tab.draft.assertions.len();
        for kv in suggested {
            if !tab.draft.assertions.iter().any(|a| a.key == kv.key) {
                tab.draft.assertions.push(kv);
            }
        }
        let added = tab.draft.assertions.len() - before;
        tab.section = RequestSection::Assert;
        self.say(
            NoticeKind::Good,
            format!("Added {added} assertions; save the request to keep them"),
        );
    }

    /// Imports `files` (an OpenAPI file, a Postman collection with its environments, or an
    /// Insomnia export) into the open collection and shows what came of it. Says so when a
    /// secret ends up in a plain file.
    pub fn import(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let warned = self.session.secret_status().warning;
        if let Some(CommandOutput::Imported(report)) = self.exec(EngineCommand::Import {
            files,
            folder: PathBuf::new(),
            environment: None,
            overwrite: false,
        }) {
            self.say(
                NoticeKind::Good,
                format!(
                    "Imported {} requests from {}",
                    report.summary.imported, report.title
                ),
            );
            self.dialog = Some(Dialog::Imported(Box::new(report)));
            if !warned {
                self.warn_about_secrets();
            }
        }
    }

    /// Shows the request at `path`, opening a tab for it if needed.
    pub fn open_request(&mut self, path: &Path) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active_tab = Some(i);
            return;
        }
        if let Some(CommandOutput::RequestDetails { request, .. }) =
            self.exec(EngineCommand::GetRequest {
                relative_path: path.to_path_buf(),
            })
        {
            self.tabs
                .push(RequestTab::new(path.to_path_buf(), *request));
            self.active_tab = Some(self.tabs.len() - 1);
        }
    }

    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index).live.stop();
        self.active_tab = match self.active_tab {
            _ if self.tabs.is_empty() => None,
            Some(a) if a > index => Some(a - 1),
            Some(a) if a == index => Some(index.min(self.tabs.len() - 1)),
            other => other,
        };
    }

    #[must_use]
    pub fn active(&self) -> Option<&RequestTab> {
        self.active_tab.and_then(|i| self.tabs.get(i))
    }

    pub fn active_mut(&mut self) -> Option<&mut RequestTab> {
        self.active_tab.and_then(|i| self.tabs.get_mut(i))
    }

    /// Writes the active tab's edits to its file.
    pub fn save_active(&mut self) {
        let Some(tab) = self.active() else {
            return;
        };
        let (path, draft) = (tab.path.clone(), tab.draft.clone());
        if self
            .exec(EngineCommand::SaveRequest {
                relative_path: path.clone(),
                request: Box::new(draft.clone()),
            })
            .is_some()
        {
            if let Some(tab) = self.active_mut() {
                tab.saved = draft;
            }
            self.say(NoticeKind::Good, format!("Saved {}", path.display()));
        }
    }

    /// Plans a run of the active tab's draft; the caller executes it (on a worker thread) and
    /// hands the result to [`Workbench::finish_run`].
    pub fn start_run(&mut self) -> Option<(RunTicket, apicraft_engine::RunPlan)> {
        let tab = self.active()?;
        let (path, draft) = (tab.path.clone(), tab.draft.clone());
        let mut plan = match self.session.plan_run(&path, Some(&draft)) {
            Ok(p) => p,
            Err(e) => {
                self.fail(&e);
                return None;
            }
        };
        self.next_ticket += 1;
        let ticket = self.next_ticket;
        let tab = self.active_mut()?;
        // Sending again replaces a run that is still going.
        tab.live.stop();
        tab.live = LiveRun::follow(&mut plan);
        tab.running = true;
        tab.run_ticket = ticket;
        Some((RunTicket { path, ticket }, plan))
    }

    /// Stops the run of the active tab. Its result still comes, with what arrived so far.
    pub fn stop_active(&mut self) {
        if let Some(tab) = self.active() {
            tab.live.stop();
        }
    }

    /// Stops every run under way, because nobody will see its result.
    pub fn stop_runs(&mut self) {
        for tab in &self.tabs {
            tab.live.stop();
        }
        self.runner_queue.clear();
        if let Some(live) = self.runner_live.take() {
            live.stop();
        }
    }

    /// Takes in a finished run.
    pub fn finish_run(&mut self, ticket: &RunTicket, mut result: RunResult) {
        if ticket.ticket < self.first_ticket {
            return;
        }
        self.session.apply_run(&mut result);
        let report = result.report;
        // Nobody waits for a run that was stopped because its tab was closed.
        let stopped = result.cancelled;
        let summary = match (&report.response, &report.error) {
            (Some(r), error) if r.stream.is_some() => (
                match error {
                    None if report.passed() => NoticeKind::Good,
                    _ => NoticeKind::Bad,
                },
                format!("{} {} · {}", r.status, r.reason, live::summary(r)),
            ),
            (Some(r), _) => {
                let (ok, bad) = report.check_counts();
                let checks = if ok + bad > 0 {
                    format!(" · checks {ok}/{}", ok + bad)
                } else {
                    String::new()
                };
                (
                    if report.passed() {
                        NoticeKind::Good
                    } else {
                        NoticeKind::Bad
                    },
                    format!("{} {} · {} ms{checks}", r.status, r.reason, r.duration_ms),
                )
            }
            (None, Some(e)) => (NoticeKind::Bad, e.clone()),
            (None, None) => (NoticeKind::Info, String::from("Done")),
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.run_ticket == ticket.ticket) {
            tab.running = false;
            let stream = report.response.as_ref().is_some_and(|r| r.stream.is_some());
            if stream != (tab.response_section == ResponseSection::Events)
                && matches!(
                    tab.response_section,
                    ResponseSection::Body | ResponseSection::Events
                )
            {
                tab.response_section = if stream {
                    ResponseSection::Events
                } else {
                    ResponseSection::Body
                };
            }
            tab.report = Some(report);
            self.say(summary.0, summary.1);
        } else if !stopped {
            self.say(summary.0, summary.1);
        }
    }

    /// Back to the start screen; the preferences, recent list included, stay.
    pub fn close_collection(&mut self) {
        let prefs = std::mem::take(&mut self.prefs);
        let keychain = self.session.keychain();
        let browser = self.session.browser();
        if let Some(login) = &self.login {
            login.cancel();
        }
        self.stop_runs();
        *self = Self {
            prefs,
            next_ticket: self.next_ticket,
            first_ticket: self.next_ticket + 1,
            ..Self::default()
        };
        self.session.set_keychain(keychain);
        self.session.set_browser(browser);
    }

    pub fn select_environment(&mut self, name: Option<String>) {
        self.exec(EngineCommand::SelectEnvironment { name });
    }

    /// Opens the environment editor on the active environment.
    pub fn edit_environments(&mut self) {
        self.dialog = Some(Dialog::Environments {
            selected: self.session.active_environment_name().map(str::to_string),
            new_env: String::new(),
            new_key: String::new(),
            new_value: String::new(),
            new_secret: false,
            limit: None,
        });
    }

    /// Opens the cookie dialog, or reads the cookies again when it is open.
    pub fn show_cookies(&mut self, reveal: bool) {
        if let Some(CommandOutput::Cookies {
            enabled, cookies, ..
        }) = self.exec(EngineCommand::ListCookies { reveal })
        {
            self.dialog = Some(Dialog::Cookies {
                reveal,
                enabled,
                cookies,
            });
        }
    }

    pub fn create_request(
        &mut self,
        folder: PathBuf,
        name: String,
        method: HttpMethod,
        url: String,
    ) {
        if let Some(CommandOutput::Written { path }) = self.exec(EngineCommand::CreateRequest {
            folder: Some(folder),
            name,
            method: Some(method),
            url: (!url.trim().is_empty()).then_some(url),
        }) {
            self.open_request(&path);
            self.say(NoticeKind::Good, format!("Created {}", path.display()));
        }
    }

    pub fn create_folder(&mut self, path: PathBuf) {
        if self
            .exec(EngineCommand::CreateFolder { path: path.clone() })
            .is_some()
        {
            self.collapsed.remove(&path);
            self.say(
                NoticeKind::Good,
                format!("Created folder {}", path.display()),
            );
        }
    }

    pub fn rename_request(&mut self, path: &Path, name: String) {
        if let Some(CommandOutput::Renamed { from, to }) = self.exec(EngineCommand::RenameRequest {
            relative_path: path.to_path_buf(),
            name: name.clone(),
        }) {
            for tab in &mut self.tabs {
                if tab.path == from {
                    tab.path.clone_from(&to);
                    tab.saved.meta.name.clone_from(&name);
                    tab.draft.meta.name.clone_from(&name);
                }
            }
        }
    }

    /// Moves the request at `path` into `folder` (empty means the collection root). Open tabs
    /// follow the file and keep their edits.
    pub fn move_request(&mut self, path: &Path, folder: PathBuf) {
        let Some(CommandOutput::Moved { from, to }) = self.exec(EngineCommand::MoveRequest {
            relative_path: path.to_path_buf(),
            folder: folder.clone(),
        }) else {
            return;
        };
        if from == to {
            return;
        }
        for tab in &mut self.tabs {
            if tab.path == from {
                tab.path.clone_from(&to);
            }
        }
        let name = self
            .session
            .active_collection()
            .and_then(|c| c.item(&to))
            .map(|i| i.request.meta.name.clone())
            .unwrap_or_else(|| to.display().to_string());
        let place = if folder.as_os_str().is_empty() {
            String::from("the collection root")
        } else {
            folder.display().to_string()
        };
        self.collapsed.remove(&folder);
        self.say(NoticeKind::Good, format!("Moved {name} to {place}"));
    }

    /// Drops `path` from the recent collections.
    pub fn forget_recent(&mut self, path: &str) {
        self.prefs.recent.retain(|p| p != path);
    }

    pub fn duplicate_request(&mut self, path: &Path) {
        if let Some(CommandOutput::Written { path }) = self.exec(EngineCommand::DuplicateRequest {
            relative_path: path.to_path_buf(),
        }) {
            self.open_request(&path);
        }
    }

    pub fn delete_request(&mut self, path: &Path) {
        if self
            .exec(EngineCommand::DeleteRequest {
                relative_path: path.to_path_buf(),
            })
            .is_some()
        {
            if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
                self.close_tab(i);
            }
            self.say(NoticeKind::Info, format!("Deleted {}", path.display()));
        }
    }

    /// Starts a collection run: every request, or those under `folder`. The app runs them one
    /// at a time on a worker thread ([`Workbench::next_runner_step`]), so the window stays live
    /// and variables set by one request reach the next.
    pub fn run_collection(&mut self, folder: Option<PathBuf>) {
        if self.runner_busy || !self.runner_queue.is_empty() {
            self.say(NoticeKind::Info, "A collection run is already going");
            return;
        }
        match self.session.runner_paths(folder.as_deref()) {
            Ok(paths) if paths.is_empty() => self.say(NoticeKind::Info, "Nothing to run"),
            Ok(paths) => {
                self.runner = Some(RunnerReport::default());
                self.runner_total = paths.len();
                self.runner_queue = paths.into();
                self.runner_started = Some(std::time::Instant::now());
                self.dialog = Some(Dialog::Runner);
                self.say(NoticeKind::Info, "Running the collection");
            }
            Err(e) => self.fail(&e),
        }
    }

    /// The next request of the collection run to execute, unless one is already running.
    pub fn next_runner_step(&mut self) -> Option<(PathBuf, apicraft_engine::RunPlan)> {
        if self.runner_busy {
            return None;
        }
        while let Some(path) = self.runner_queue.pop_front() {
            match self.session.plan_run(&path, None) {
                Ok(plan) => {
                    self.runner_busy = true;
                    self.runner_live = Some(plan.live.clone());
                    return Some((path, plan));
                }
                Err(e) => {
                    if let Some(report) = self.runner.as_mut() {
                        report.record(RunnerEntry {
                            name: path.display().to_string(),
                            path,
                            status: None,
                            duration_ms: None,
                            passed_checks: 0,
                            failed_checks: 0,
                            passed: false,
                            error: Some(e.to_string()),
                        });
                    }
                }
            }
        }
        self.end_runner();
        None
    }

    /// Takes in one finished request of the collection run.
    pub fn finish_runner_step(&mut self, path: PathBuf, mut result: RunResult) {
        if !self.session.is_run_here(&result) {
            // Of a collection that is closed. A step of the open one may be under way.
            self.runner_busy = self.runner_live.is_some();
            return;
        }
        if self.runner_live.take().is_none() {
            // It belongs to a collection that is closed.
            self.runner_busy = false;
            return;
        }
        self.session.apply_run(&mut result);
        if let Some(report) = self.runner.as_mut() {
            report.record(RunnerEntry::from_report(path, &result.report));
        }
        self.runner_busy = false;
        if self.runner_queue.is_empty() {
            self.end_runner();
        }
    }

    /// Clears a tab's running mark when its run could not start.
    pub fn cancel_run(&mut self, ticket: &RunTicket) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.run_ticket == ticket.ticket) {
            tab.running = false;
        }
    }

    /// Ends the collection run when its next request could not start.
    pub fn abort_runner(&mut self, path: &Path) {
        self.runner_queue.clear();
        self.runner_busy = false;
        if let Some(report) = self.runner.as_mut() {
            report.stopped_early = true;
            report.record(RunnerEntry {
                path: path.to_path_buf(),
                name: path.display().to_string(),
                status: None,
                duration_ms: None,
                passed_checks: 0,
                failed_checks: 0,
                passed: false,
                error: Some(String::from("could not start a worker thread")),
            });
        }
        self.end_runner();
    }

    /// Whether a collection run is going, and how far it got.
    #[must_use]
    pub fn runner_progress(&self) -> Option<(usize, usize)> {
        let done = self.runner.as_ref().map_or(0, |r| r.entries.len());
        (self.runner_busy || !self.runner_queue.is_empty()).then_some((done, self.runner_total))
    }

    fn end_runner(&mut self) {
        let Some(started) = self.runner_started.take() else {
            return;
        };
        if let Some(report) = self.runner.as_mut() {
            report.duration_ms = started.elapsed().as_millis();
            let (passed, failed, ms) = (report.passed, report.failed, report.duration_ms);
            let kind = if failed == 0 {
                NoticeKind::Good
            } else {
                NoticeKind::Bad
            };
            self.say(
                kind,
                format!("Runner: {passed} passed, {failed} failed in {ms} ms"),
            );
        }
    }

    pub fn reload(&mut self) {
        if self.exec(EngineCommand::ReloadCollection).is_some() {
            let tabs = std::mem::take(&mut self.tabs);
            for mut tab in tabs {
                if let Some(item) = self
                    .session
                    .active_collection()
                    .and_then(|c| c.item(&tab.path))
                {
                    if !tab.is_dirty() {
                        tab.draft = item.request.clone();
                    }
                    tab.saved = item.request.clone();
                    self.tabs.push(tab);
                } else {
                    tab.live.stop();
                }
            }
            if self.active_tab.is_some_and(|i| i >= self.tabs.len()) {
                self.active_tab = self.tabs.len().checked_sub(1);
            }
            self.say(NoticeKind::Info, "Reloaded from disk");
        }
    }

    #[must_use]
    pub fn environment_view(&self, name: &str) -> Option<EnvironmentView> {
        self.session.environment_view(name, true).ok()
    }

    pub fn copy_curl(&mut self) -> Option<String> {
        let tab = self.active()?;
        let (path, draft) = (tab.path.clone(), tab.draft.clone());
        match self.exec(EngineCommand::ExportCurl {
            relative_path: path,
            draft: Some(Box::new(draft)),
        }) {
            Some(CommandOutput::Curl { command }) => {
                self.say(NoticeKind::Good, "Copied as curl");
                Some(command)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collection(tag: &str) -> Result<PathBuf, std::io::Error> {
        let tmp = std::env::temp_dir().join(format!("apicraft_ui_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        std::fs::write(tmp.join("bruno.json"), r#"{"name":"UI"}"#)?;
        std::fs::write(
            tmp.join("a.bru"),
            "meta {\n  name: A\n  type: http\n  seq: 1\n}\n\nget {\n  url: http://127.0.0.1:1/a\n  body: none\n  auth: none\n}\n",
        )?;
        Ok(tmp)
    }

    #[test]
    fn edits_save_rename_and_close() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("flow")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        assert_eq!(wb.tabs.len(), 1);
        let tab = wb.active_mut().ok_or("tab")?;
        tab.draft.url = String::from("http://127.0.0.1:1/b");
        assert!(tab.is_dirty());
        wb.save_active();
        assert!(!wb.active().ok_or("tab")?.is_dirty());
        assert!(std::fs::read_to_string(dir.join("a.bru"))?.contains("/b"));

        wb.rename_request(Path::new("a.bru"), String::from("Bee"));
        assert_eq!(wb.active().ok_or("tab")?.path, PathBuf::from("Bee.bru"));

        wb.create_request(
            PathBuf::new(),
            String::from("New"),
            HttpMethod::Post,
            String::new(),
        );
        assert_eq!(wb.tabs.len(), 2);
        assert_eq!(wb.active_tab, Some(1));
        wb.close_tab(0);
        assert_eq!(wb.active_tab, Some(0));
        assert_eq!(wb.active().ok_or("tab")?.title(), "New");

        // A failing run comes back as a report, not a crash.
        let (ticket, plan) = wb.start_run().ok_or("plan")?;
        let result = plan.execute(wb.session.transport().as_ref());
        wb.finish_run(&ticket, result);
        let tab = wb.active().ok_or("tab")?;
        assert!(!tab.running);
        assert!(tab.report.as_ref().is_some_and(|r| r.error.is_some()));
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Bad));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn opening_a_collection_remembers_it_and_closing_keeps_prefs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("recent")?;
        let mut wb = Workbench::new();
        wb.prefs.theme = crate::prefs::ThemeChoice::Dark;
        wb.prefs.sidebar_width = 333.0;
        assert!(wb.open_collection(dir.clone()));
        assert_eq!(wb.prefs.recent_paths(), vec![dir.clone()]);

        wb.close_collection();
        assert!(!wb.has_collection());
        assert!(wb.tabs.is_empty());
        assert_eq!(wb.prefs.recent_paths(), vec![dir.clone()]);
        assert_eq!(wb.prefs.theme, crate::prefs::ThemeChoice::Dark);
        assert!((wb.prefs.sidebar_width - 333.0).abs() < f32::EPSILON);

        // A folder that does not open is not remembered.
        assert!(!wb.open_collection(dir.join("missing")));
        assert_eq!(wb.prefs.recent.len(), 1);

        // Recents are stored absolute, so they reopen whatever folder the app starts in.
        assert!(wb.prefs.recent_paths().iter().all(|p| p.is_absolute()));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn moving_a_request_repoints_its_open_tab() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("move")?;
        std::fs::create_dir_all(dir.join("sub"))?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        let tab = wb.active_mut().ok_or("tab")?;
        tab.draft.url = String::from("http://127.0.0.1:1/edited");
        assert!(tab.is_dirty());

        wb.move_request(Path::new("a.bru"), PathBuf::from("sub"));
        let tab = wb.active().ok_or("tab")?;
        assert_eq!(tab.path, Path::new("sub").join("a.bru"));
        assert!(tab.is_dirty());
        assert!(dir.join("sub").join("a.bru").is_file());
        assert!(!dir.join("a.bru").exists());
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Good));

        // Moving back to the root works too, and the tab follows again.
        wb.move_request(&Path::new("sub").join("a.bru"), PathBuf::new());
        assert_eq!(wb.active().ok_or("tab")?.path, PathBuf::from("a.bru"));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn moving_into_an_unknown_folder_reports_an_error() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("move_bad")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        let before: Vec<PathBuf> = wb.tabs.iter().map(|t| t.path.clone()).collect();

        wb.move_request(Path::new("a.bru"), PathBuf::from("nowhere"));
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Bad));
        let after: Vec<PathBuf> = wb.tabs.iter().map(|t| t.path.clone()).collect();
        assert_eq!(after, before);
        assert!(dir.join("a.bru").is_file());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn removing_a_recent_collection_updates_prefs() {
        let mut wb = Workbench::new();
        wb.prefs.remember_recent(Path::new("/one"));
        wb.prefs.remember_recent(Path::new("/two"));
        wb.forget_recent("/one");
        assert_eq!(wb.prefs.recent, vec![String::from("/two")]);
        wb.forget_recent("/absent");
        assert_eq!(wb.prefs.recent, vec![String::from("/two")]);
    }

    #[test]
    fn collection_run_goes_one_request_at_a_time() -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("runner")?;
        std::fs::write(
            dir.join("b.bru"),
            "meta {\n  name: B\n  type: http\n  seq: 2\n}\n\nget {\n  url: http://127.0.0.1:1/b\n  body: none\n  auth: none\n}\n",
        )?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        wb.run_collection(None);
        assert_eq!(wb.runner_progress(), Some((0, 2)));
        assert_eq!(wb.dialog, Some(Dialog::Runner));

        let (path, plan) = wb.next_runner_step().ok_or("first step")?;
        // One request at a time: no second step while the first is out.
        assert!(wb.next_runner_step().is_none());
        let result = plan.execute(wb.session.transport().as_ref());
        wb.finish_runner_step(path, result);
        assert_eq!(wb.runner_progress(), Some((1, 2)));

        let (path, plan) = wb.next_runner_step().ok_or("second step")?;
        let result = plan.execute(wb.session.transport().as_ref());
        wb.finish_runner_step(path, result);
        assert_eq!(wb.runner_progress(), None);
        assert!(wb.next_runner_step().is_none());
        let report = wb.runner.as_ref().ok_or("report")?;
        assert_eq!((report.passed, report.failed), (0, 2));
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Bad));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_step_of_a_closed_collection_is_no_step_of_the_next()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = collection("runner_closed")?;
        let mut wb = Workbench::new();
        assert!(wb.open_collection(dir.clone()));
        wb.run_collection(None);
        let (old_path, plan) = wb.next_runner_step().ok_or("old step")?;
        let old = plan.execute(wb.session.transport().as_ref());

        wb.close_collection();
        assert!(wb.open_collection(dir.clone()));
        wb.run_collection(None);
        let (path, plan) = wb.next_runner_step().ok_or("new step")?;
        wb.finish_runner_step(old_path, old);
        // The new one is still under way, and nothing is counted yet.
        assert_eq!(wb.runner_progress(), Some((0, 1)));
        let result = plan.execute(wb.session.transport().as_ref());
        wb.finish_runner_step(path, result);
        assert_eq!(wb.runner_progress(), None);
        assert_eq!(wb.runner.as_ref().map(|r| r.entries.len()), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn an_agent_approval_opens_the_dialog_and_can_be_answered()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_ui_agent_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("approvals"))?;
        std::fs::write(
            dir.join("approvals/abc-1.json"),
            r#"{"id":"abc-1","created_at":1,"collection":"c","environment":null,"method":"DELETE",
                "url":"http://h/x","origin":"request.run x.bru","status":"pending",
                "decided_at":null,"reason":null}"#,
        )?;
        let mut wb = Workbench::new();
        wb.session.set_agent_dir(dir.clone());
        wb.poll_agents(std::time::Instant::now());
        assert_eq!(wb.agents.approvals.len(), 1);
        assert!(matches!(wb.dialog, Some(Dialog::Agent { .. })));
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Info));

        wb.decide_approval("abc-1", false, Some(String::from("no")));
        assert!(wb.agents.approvals.is_empty());
        let file = std::fs::read_to_string(dir.join("approvals/abc-1.json"))?;
        assert!(file.contains("denied") && file.contains("\"no\""));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn suggestions_and_diffs_use_the_open_response() {
        let mut wb = Workbench::new();
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/sample-collection");
        assert!(wb.open_collection(sample));
        wb.suggest_active();
        assert_eq!(wb.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Bad));
        assert!(!wb.has_response());

        let Some(tab) = wb.active_mut() else {
            return;
        };
        let before = tab.draft.assertions.len();
        tab.report = Some(RunReport {
            response: Some(apicraft_engine::HttpResponse {
                status: 200,
                body: String::from(r#"{"ok":true}"#),
                ..apicraft_engine::HttpResponse::default()
            }),
            ..RunReport::default()
        });
        assert!(wb.has_response());
        wb.suggest_active();
        let tab = wb.active();
        assert!(tab.is_some_and(|t| t.is_dirty() && t.draft.assertions.len() > before));
        assert!(tab.is_some_and(|t| t.draft.assertions.iter().any(|a| a.key == "res.body.ok")));

        wb.diff_active();
        assert!(matches!(&wb.dialog, Some(Dialog::Diff(d)) if d.missing_snapshot));
    }
}
