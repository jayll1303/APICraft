//! The run pipeline of one request: variables, scripts, sending, post-response variables,
//! assertions and tests.
//!
//! A run is planned on the session ([`RunPlan`], owned data that can move to a worker thread),
//! executed against a transport, and its variable changes applied back to the session.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;

use apicraft_core::{BruRequest, HttpMethod, RequestBody, interpolate, unresolved_variables};
use apicraft_http::{
    AssertionOutcome, CookieOrigin, HttpError, HttpResponse, HttpTransport, ResponseView,
    evaluate_assertions, prepare, resolve_response_value,
};
use apicraft_script::{
    Phase, ScriptContext, ScriptRequest, ScriptResponse, TestResult, run_script,
};
use serde::Serialize;

use crate::cookies::{RunHooks, masked_header};

/// The request as it went on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Everything one run produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct RunReport {
    /// The request file, relative to the collection root (none for an unsaved draft).
    #[serde(serialize_with = "crate::slash::opt")]
    pub path: Option<PathBuf>,
    pub name: String,
    pub sent: Option<SentRequest>,
    pub response: Option<HttpResponse>,
    /// Why no response came (bad URL, network, TLS).
    pub error: Option<String>,
    pub assertions: Vec<AssertionOutcome>,
    pub tests: Vec<TestResult>,
    pub logs: Vec<String>,
    pub script_errors: Vec<String>,
    /// `{{variables}}` the request used that had no value.
    pub unresolved: Vec<String>,
    /// A `curl` command that sends the same request, without the cookies of the jar.
    pub curl: Option<String>,
    /// Cookies the run sent and received, redirects included. They are secrets, so they are not
    /// part of the output; the session redacts them.
    #[serde(skip)]
    pub cookies: Vec<(String, String)>,
}

impl RunReport {
    /// A response came, and every assertion, test and script passed.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.error.is_none()
            && self.script_errors.is_empty()
            && self.assertions.iter().all(|a| a.passed)
            && self.tests.iter().all(|t| t.passed)
    }

    /// Passed and failed checks (assertions and tests).
    #[must_use]
    pub fn check_counts(&self) -> (usize, usize) {
        let passed = self.assertions.iter().filter(|a| a.passed).count()
            + self.tests.iter().filter(|t| t.passed).count();
        let total = self.assertions.len() + self.tests.len();
        (passed, total - passed)
    }
}

/// A run ready to execute: owned, so it can move to a worker thread.
#[derive(Debug, Clone)]
pub struct RunPlan {
    pub path: Option<PathBuf>,
    /// The request with folder and collection headers, auth and vars applied.
    pub request: BruRequest,
    /// Scripts of the collection, then each folder, then the request.
    pub pre_scripts: Vec<String>,
    pub post_scripts: Vec<String>,
    pub test_scripts: Vec<String>,
    pub env_vars: BTreeMap<String, String>,
    pub runtime_vars: BTreeMap<String, String>,
    /// `.env` values, read as `{{process.env.NAME}}`.
    pub dotenv: BTreeMap<String, String>,
    pub base_dir: PathBuf,
    /// Agent mode's checks, run on the final request just before it is sent.
    pub guard: Option<crate::SendGuard>,
    /// The jars of the collection, and the environment whose jar this run uses.
    pub cookies: crate::CookieStore,
    pub cookie_env: String,
}

/// A finished run: the report and the variables as the scripts left them.
#[derive(Debug, Clone)]
pub struct RunResult {
    pub report: RunReport,
    pub runtime_vars: BTreeMap<String, String>,
    pub env_vars: BTreeMap<String, String>,
}

fn body_text(body: &RequestBody) -> String {
    match body {
        RequestBody::Json(s) | RequestBody::Text(s) | RequestBody::Xml(s) => s.clone(),
        RequestBody::Graphql { query, .. } => query.clone(),
        RequestBody::None | RequestBody::FormUrlEncoded(_) | RequestBody::MultipartForm(_) => {
            String::new()
        }
    }
}

fn with_body_text(body: &RequestBody, text: String) -> RequestBody {
    match body {
        RequestBody::Json(_) => RequestBody::Json(text),
        RequestBody::Text(_) => RequestBody::Text(text),
        RequestBody::Xml(_) => RequestBody::Xml(text),
        RequestBody::Graphql { variables, .. } => RequestBody::Graphql {
            query: text,
            variables: variables.clone(),
        },
        RequestBody::None if !text.is_empty() => RequestBody::Text(text),
        other => other.clone(),
    }
}

/// Every text of `request` that may hold a `{{variable}}`: URL, parameters, headers, body and
/// auth.
pub(crate) fn variable_text(request: &BruRequest) -> String {
    let mut out = request.url.clone();
    let mut push = |s: &str| {
        out.push('\n');
        out.push_str(s);
    };
    for kv in request
        .query_params
        .iter()
        .chain(&request.path_params)
        .chain(&request.headers)
        .filter(|kv| kv.enabled)
    {
        push(&kv.key);
        push(&kv.value);
    }
    push(&body_text(&request.body));
    if let RequestBody::FormUrlEncoded(fields) | RequestBody::MultipartForm(fields) = &request.body
    {
        for kv in fields.iter().filter(|kv| kv.enabled) {
            push(&kv.value);
        }
    }
    if let RequestBody::Graphql { variables, .. } = &request.body {
        push(variables);
    }
    match &request.auth {
        apicraft_core::AuthConfig::Bearer { token } => push(token),
        apicraft_core::AuthConfig::Basic { username, password } => {
            push(username);
            push(password);
        }
        apicraft_core::AuthConfig::ApiKey { key, value, .. } => {
            push(key);
            push(value);
        }
        apicraft_core::AuthConfig::None | apicraft_core::AuthConfig::Inherit => {}
    }
    out
}

impl RunPlan {
    /// The variables a `{{name}}` reads: `.env` (as `process.env.*`), then the environment,
    /// then the request's (and its folders') vars, then runtime variables, later winning.
    #[must_use]
    pub fn variables(
        &self,
        runtime: &BTreeMap<String, String>,
        env: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut vars: BTreeMap<String, String> = self
            .dotenv
            .iter()
            .map(|(k, v)| (format!("process.env.{k}"), v.clone()))
            .collect();
        vars.extend(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let base = vars.clone();
        for kv in self.request.pre_request_vars.iter().filter(|kv| kv.enabled) {
            vars.insert(kv.key.clone(), interpolate(&kv.value, &base));
        }
        vars.extend(runtime.iter().map(|(k, v)| (k.clone(), v.clone())));
        vars
    }

    /// What an approval names as the source of the request.
    fn origin(&self) -> String {
        self.path.as_ref().map_or_else(
            || String::from("request.run (draft)"),
            |p| format!("request.run {}", p.display()),
        )
    }

    /// Sends the request through `transport`.
    #[must_use]
    pub fn execute(&self, transport: &dyn HttpTransport) -> RunResult {
        let mut report = RunReport {
            path: self.path.clone(),
            name: self.request.meta.name.clone(),
            ..RunReport::default()
        };
        let mut request = self.request.clone();
        let mut ctx = ScriptContext {
            vars: self.runtime_vars.clone(),
            env: self.env_vars.clone(),
            request: ScriptRequest {
                method: request.method.as_http_verb().to_string(),
                url: request.url.clone(),
                headers: request
                    .headers
                    .iter()
                    .filter(|h| h.enabled)
                    .map(|h| (h.key.clone(), h.value.clone()))
                    .collect(),
                body: body_text(&request.body),
            },
            response: None,
        };

        // Pre-request scripts may change the request and set variables it uses.
        if !self.pre_scripts.is_empty() {
            for script in &self.pre_scripts {
                let out = run_script(Phase::PreRequest, script, &mut ctx);
                absorb(&mut report, out.logs, out.tests, out.error);
            }
            if let Some(m) = HttpMethod::from_bru_block(&ctx.request.method.to_ascii_lowercase()) {
                request.method = m;
            }
            request.url.clone_from(&ctx.request.url);
            request.headers = ctx
                .request
                .headers
                .iter()
                .map(|(k, v)| apicraft_core::KeyValue::new(k, v, true))
                .collect();
            request.body = with_body_text(&request.body, ctx.request.body.clone());
        }

        let vars = self.variables(&ctx.vars, &ctx.env);
        let mut used = request.url.clone();
        for kv in request.headers.iter().chain(&request.query_params) {
            if kv.enabled {
                used.push_str(&kv.value);
            }
        }
        used.push_str(&body_text(&request.body));
        report.unresolved = unresolved_variables(&used, &vars);

        let prepared = match prepare(&request, &vars, &self.base_dir) {
            Ok(p) => p,
            Err(e) => {
                report.error = Some(e.to_string());
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                };
            }
        };
        report.curl = Some(prepared.to_curl());
        report.sent = Some(SentRequest {
            method: prepared.method.as_http_verb().to_string(),
            url: prepared.url.clone(),
            headers: prepared.headers.clone(),
            body: prepared.body_text(),
        });

        // The jar's cookies show by name only.
        if prepared.header("cookie").is_none()
            && let Some(sent) = &mut report.sent
            && let Some(origin) = CookieOrigin::parse(&prepared.url)
        {
            let jar = self.cookies.header(&self.cookie_env, &origin);
            if !jar.is_empty() {
                sent.headers
                    .push((String::from("Cookie"), masked_header(&jar)));
            }
        }

        if let Some(guard) = &self.guard {
            if let Err(reason) = guard.check(&prepared, &self.origin()) {
                report.error = Some(format!("blocked by agent policy: {reason}"));
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                };
            }
        }

        let origin = self.origin();
        let hooks = RunHooks {
            cookies: &self.cookies,
            env: &self.cookie_env,
            guard: self.guard.as_ref(),
            origin: &origin,
            seen: RefCell::default(),
            approved: Cell::new(
                self.guard
                    .as_ref()
                    .is_some_and(|g| g.needs_approval(&prepared)),
            ),
        };
        let sent = transport.send_with(&prepared, &hooks);
        report.cookies = hooks.seen.into_inner();
        let response = match sent {
            Ok(r) => r,
            Err(e) => {
                report.error = Some(match e {
                    HttpError::Refused(reason) => {
                        format!("blocked by agent policy: redirect refused: {reason}")
                    }
                    other => other.to_string(),
                });
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                };
            }
        };

        let view = ResponseView::of(&response);
        for kv in request.post_response_vars.iter().filter(|kv| kv.enabled) {
            let expr = kv.value.trim();
            let value = if expr.starts_with("res.") || expr == "res" {
                resolve_response_value(expr, &view)
            } else {
                Some(interpolate(expr, &vars))
            };
            if let Some(v) = value {
                ctx.vars.insert(kv.key.clone(), v);
            }
        }

        ctx.response = Some(ScriptResponse {
            status: response.status,
            headers: response.headers.clone(),
            body: response.body.clone(),
            duration_ms: response.duration_ms,
        });
        for script in &self.post_scripts {
            let out = run_script(Phase::PostResponse, script, &mut ctx);
            absorb(&mut report, out.logs, out.tests, out.error);
        }

        let vars_after = self.variables(&ctx.vars, &ctx.env);
        report.assertions = evaluate_assertions(&request.assertions, &view, &vars_after);

        for script in &self.test_scripts {
            let out = run_script(Phase::Tests, script, &mut ctx);
            absorb(&mut report, out.logs, out.tests, out.error);
        }

        report.response = Some(response);
        RunResult {
            report,
            runtime_vars: ctx.vars,
            env_vars: ctx.env,
        }
    }
}

fn absorb(
    report: &mut RunReport,
    logs: Vec<String>,
    tests: Vec<TestResult>,
    error: Option<String>,
) {
    report.logs.extend(logs);
    report.tests.extend(tests);
    if let Some(e) = error {
        report.script_errors.push(e);
    }
}

/// One line of the session's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryEntry {
    #[serde(serialize_with = "crate::slash::opt")]
    pub path: Option<PathBuf>,
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub duration_ms: Option<u128>,
    pub passed: bool,
    /// Seconds since the Unix epoch.
    pub at: u64,
}

impl HistoryEntry {
    #[must_use]
    pub fn of(report: &RunReport) -> Self {
        Self {
            path: report.path.clone(),
            name: report.name.clone(),
            method: report
                .sent
                .as_ref()
                .map(|s| s.method.clone())
                .unwrap_or_default(),
            url: report
                .sent
                .as_ref()
                .map(|s| s.url.clone())
                .unwrap_or_default(),
            status: report.response.as_ref().map(|r| r.status),
            duration_ms: report.response.as_ref().map(|r| r.duration_ms),
            passed: report.passed(),
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }
}

/// One request's line in a collection run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunnerEntry {
    #[serde(serialize_with = "crate::slash::path")]
    pub path: PathBuf,
    pub name: String,
    pub status: Option<u16>,
    pub duration_ms: Option<u128>,
    pub passed_checks: usize,
    pub failed_checks: usize,
    pub passed: bool,
    pub error: Option<String>,
}

impl RunnerEntry {
    /// The runner line of one finished run.
    #[must_use]
    pub fn from_report(path: PathBuf, run: &RunReport) -> Self {
        let (passed_checks, failed_checks) = run.check_counts();
        Self {
            path,
            name: run.name.clone(),
            status: run.response.as_ref().map(|r| r.status),
            duration_ms: run.response.as_ref().map(|r| r.duration_ms),
            passed_checks,
            failed_checks,
            passed: run.passed(),
            error: run
                .error
                .clone()
                .or_else(|| run.script_errors.first().cloned()),
        }
    }
}

/// What a collection run produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct RunnerReport {
    pub entries: Vec<RunnerEntry>,
    pub passed: usize,
    pub failed: usize,
    pub duration_ms: u128,
    pub stopped_early: bool,
}

impl RunnerReport {
    /// Adds a line and counts it.
    pub fn record(&mut self, entry: RunnerEntry) {
        if entry.passed {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        self.entries.push(entry);
    }
}
