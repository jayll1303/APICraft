//! The run pipeline of one request: variables, scripts, sending, post-response variables,
//! assertions and tests.
//!
//! A run is planned on the session ([`RunPlan`], owned data that can move to a worker thread),
//! executed against a transport, and its variable changes applied back to the session.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use apicraft_core::{
    AuthConfig, BruRequest, HttpMethod, RequestBody, interpolate, unresolved_variables,
};
use apicraft_http::{
    AssertionOutcome, CookieOrigin, HttpError, HttpResponse, HttpTransport, PreparedRequest,
    ResponseView, StreamEnd, StreamKind, evaluate_assertions, parse_events, prepare,
    resolve_response_value,
};
use apicraft_script::{
    Phase, ScriptContext, ScriptRequest, ScriptResponse, TestResult, run_script,
};
use serde::Serialize;

use crate::agent::BLOCKED;
use crate::cookies::{RunHooks, labelled, masked_header};
use crate::oauth::{self, Sender};
use crate::{Redactor, SecretRules};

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
    /// Why no response came (bad URL, network, TLS), or why a stream broke off.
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
    /// OAuth 2 tokens the run used or received, treated in the same way.
    #[serde(skip)]
    pub tokens: Vec<(String, String)>,
    /// What the policy and a person decided, in agent mode. For the activity log.
    #[serde(skip)]
    pub policy: crate::activity::PolicyOutcome,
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
    /// The secrets that may only go to some hosts. They are not in `env_vars`.
    pub secrets: SecretRules,
    /// The OAuth 2 tokens of the environment.
    pub tokens: crate::TokenStore,
    /// How a response that is a stream is followed and stopped.
    pub live: crate::Live,
}

/// A finished run: the report and the variables as the scripts left them.
#[derive(Debug, Clone)]
pub struct RunResult {
    pub report: RunReport,
    pub runtime_vars: BTreeMap<String, String>,
    pub env_vars: BTreeMap<String, String>,
    /// Whether the run was stopped from outside.
    pub cancelled: bool,
}

fn body_text(body: &RequestBody) -> String {
    match body {
        RequestBody::Json(s) | RequestBody::Text(s) | RequestBody::Xml(s) => s.clone(),
        RequestBody::Graphql { query, .. } => query.clone(),
        RequestBody::None | RequestBody::FormUrlEncoded(_) | RequestBody::MultipartForm(_) => {
            String::new()
        }
        RequestBody::Ws(messages) => messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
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

/// [`variable_text`], with that of the OAuth 2 settings.
pub(crate) fn all_variable_text(request: &BruRequest) -> String {
    let mut text = variable_text(request);
    if let AuthConfig::OAuth2(oauth) = &request.auth {
        text.push('\n');
        text.push_str(&oauth::variable_text(oauth));
    }
    text
}

/// Every text of `request` that may hold a `{{variable}}`: URL, parameters, headers, body and
/// auth. OAuth 2 settings are not among them: they are part of other requests.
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
        apicraft_core::AuthConfig::None
        | apicraft_core::AuthConfig::Inherit
        | apicraft_core::AuthConfig::OAuth2(_) => {}
    }
    out
}

/// `request` as an agent sees it: a `Cookie` header shows names only, whatever its values.
pub(crate) fn without_cookies(mut request: PreparedRequest) -> PreparedRequest {
    for (name, value) in &mut request.headers {
        if name.eq_ignore_ascii_case("cookie") {
            let pairs: Vec<(String, String)> = value
                .split(';')
                .map(|pair| pair.split_once('=').unwrap_or(("", pair)))
                .map(|(name, value)| (name.trim().to_string(), value.to_string()))
                .collect();
            *value = masked_header(&pairs);
        }
    }
    request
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
    pub(crate) fn origin(&self) -> String {
        self.path.as_ref().map_or_else(
            || String::from("request.run (draft)"),
            |p| format!("request.run {}", p.display()),
        )
    }

    /// The request as it is without its scripts, ready to send.
    ///
    /// # Errors
    /// Fails when the request is not valid or needs a secret that may not go to its host.
    pub(crate) fn prepared(&self) -> Result<PreparedRequest, crate::EngineError> {
        let refused = crate::EngineError::Other;
        let variables = |runtime: &_, env: &_| self.variables(runtime, env);
        let mut vars = self
            .secrets
            .fill(
                &self.request,
                &self.runtime_vars,
                &self.env_vars,
                [&self.runtime_vars, &self.env_vars],
                None,
                variables,
            )
            .map_err(refused)?;
        let mut request = self.request.clone();
        if let AuthConfig::OAuth2(oauth) = &self.request.auth {
            let sender = Sender {
                plan: self,
                runtime: &self.runtime_vars,
                env: &self.env_vars,
                policy: RefCell::default(),
            };
            // Without a token the variable for it stays in the text.
            match sender.stored(oauth) {
                Some(token) => token
                    .apply(oauth, &mut request, &mut vars)
                    .map_err(refused)?,
                None => oauth::place(oauth, &mut request),
            }
        }
        let prepared =
            prepare(&request, &vars, &self.base_dir).map_err(crate::EngineError::Http)?;
        self.secrets.check(&prepared).map_err(refused)?;
        Ok(prepared)
    }

    /// Sends the request through `transport`.
    #[must_use]
    pub fn execute(&self, transport: &dyn HttpTransport) -> RunResult {
        let mut result = self.run(transport);
        // Variables that were kept from the scripts are still there, unless a script set them.
        for (name, value) in &self.runtime_vars {
            if result.held.contains(name) {
                let vars = &mut result.done.runtime_vars;
                vars.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
        result.done.cancelled = self.live.cancel.load(Ordering::Relaxed);
        result.done
    }

    fn run(&self, transport: &dyn HttpTransport) -> Held {
        let variables = |runtime: &_, env: &_| self.variables(runtime, env);
        let (first_host, runtime_vars, env_vars) = self.secrets.before_scripts(
            &self.request.url,
            &self.runtime_vars,
            &self.env_vars,
            variables,
        );
        let held = self
            .runtime_vars
            .keys()
            .filter(|name| !runtime_vars.contains_key(*name))
            .cloned()
            .collect();
        Held {
            done: self.run_with(transport, first_host.as_deref(), runtime_vars, env_vars),
            held,
        }
    }

    fn run_with(
        &self,
        transport: &dyn HttpTransport,
        first_host: Option<&str>,
        runtime_vars: BTreeMap<String, String>,
        env_vars: BTreeMap<String, String>,
    ) -> RunResult {
        let mut report = RunReport {
            path: self.path.clone(),
            name: self.request.meta.name.clone(),
            ..RunReport::default()
        };
        let mut request = self.request.clone();
        let mut ctx = ScriptContext {
            vars: runtime_vars,
            env: env_vars,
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

        // What an agent's scripts and assertions may not read. A script can log a value in
        // pieces that no longer look like it, so it must not get the value at all.
        let mut hidden = self.guard.as_ref().map(|g| Redactor::new(&g.cookies));

        // Pre-request scripts may change the request and set variables it uses.
        if !self.pre_scripts.is_empty() {
            for script in &self.pre_scripts {
                run_masked(
                    hidden.as_ref(),
                    Phase::PreRequest,
                    script,
                    &mut ctx,
                    &mut report,
                );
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

        report.policy.request = Some((request.method_name().to_string(), request.url.clone()));
        let seen_for = (!self.pre_scripts.is_empty()).then_some(first_host);
        let filled = self.secrets.fill(
            &request,
            &ctx.vars,
            &ctx.env,
            [&self.runtime_vars, &self.env_vars],
            seen_for,
            |runtime, env| self.variables(runtime, env),
        );
        let mut vars = match filled {
            Ok(vars) => vars,
            Err(why) => {
                report.error = Some(format!("not sent: {why}"));
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                    cancelled: false,
                };
            }
        };
        let mut guard = self.guard.clone();
        if let AuthConfig::OAuth2(oauth) = request.auth.clone() {
            let sender = Sender {
                plan: self,
                runtime: &ctx.vars,
                env: &ctx.env,
                policy: RefCell::default(),
            };
            let ready = sender.ready(&oauth, transport).and_then(|token| {
                token.apply(&oauth, &mut request, &mut vars)?;
                Ok(token)
            });
            let policy = sender.policy.into_inner();
            report.policy.approvals.extend(policy.approvals);
            report.policy.blocked = policy.blocked;
            report.policy.request = policy.request.or(report.policy.request);
            match ready {
                Ok(token) => {
                    report.tokens = token.values();
                    if let Some(guard) = &mut guard {
                        guard.cookies.extend(token.values());
                    }
                    report.logs.extend(token.warning);
                }
                Err(why) => {
                    report.error = Some(format!("not sent: {why}"));
                    return RunResult {
                        report,
                        runtime_vars: ctx.vars,
                        env_vars: ctx.env,
                        cancelled: false,
                    };
                }
            }
        }
        let mut used = request.url.clone();
        for kv in request.headers.iter().chain(&request.query_params) {
            if kv.enabled {
                used.push_str(&kv.value);
            }
        }
        used.push_str(&body_text(&request.body));
        report.unresolved = unresolved_variables(&used, &vars);

        let prepared = prepare(&request, &vars, &self.base_dir)
            .map_err(|e| e.to_string())
            .and_then(|p| match self.secrets.check(&p) {
                Ok(()) => Ok(p),
                Err(why) => Err(format!("not sent: {why}")),
            });
        let prepared = match prepared {
            Ok(p) => p,
            Err(why) => {
                report.error = Some(why);
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                    cancelled: false,
                };
            }
        };
        if let Some(guard) = &mut guard {
            guard.hide_named(&vars);
        }
        let shown = if guard.is_some() {
            without_cookies(prepared.clone())
        } else {
            prepared.clone()
        };
        report.curl = Some(shown.to_curl());
        report.sent = Some(SentRequest {
            method: shown.method_name().to_string(),
            body: match &shown.socket {
                Some(socket) => socket.messages.join("\n"),
                None => shown.body_text(),
            },
            url: shown.url,
            headers: shown.headers,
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

        let origin = self.origin();
        if let Some(guard) = &guard {
            match guard.check(&prepared, &origin) {
                Ok(approval) => report.policy.approvals.extend(approval),
                Err(reason) => {
                    report.error = Some(format!("{BLOCKED}{reason}"));
                    report.policy.blocked = Some(reason);
                    return RunResult {
                        report,
                        runtime_vars: ctx.vars,
                        env_vars: ctx.env,
                        cancelled: false,
                    };
                }
            }
        }

        let hooks = RunHooks {
            cookies: &self.cookies,
            env: &self.cookie_env,
            guard: guard.as_ref(),
            origin: &origin,
            secrets: &self.secrets,
            live: &self.live,
            request: &prepared,
            vars: &vars,
            seen: RefCell::default(),
            approved: Cell::new(guard.as_ref().is_some_and(|g| g.needs_approval(&prepared))),
            approvals: RefCell::default(),
        };
        let sent = transport.send_with(&prepared, &hooks);
        report.cookies = hooks.seen.into_inner();
        report.policy.approvals.extend(hooks.approvals.into_inner());
        let response = match sent {
            Ok(r) => r,
            Err(e) => {
                report.error = Some(match e {
                    HttpError::Refused(reason) => {
                        report.policy.blocked = reason.strip_prefix(BLOCKED).map(str::to_string);
                        reason
                    }
                    other => other.to_string(),
                });
                return RunResult {
                    report,
                    runtime_vars: ctx.vars,
                    env_vars: ctx.env,
                    cancelled: false,
                };
            }
        };

        report.tokens.extend(
            received_texts(&response)
                .iter()
                .flat_map(|text| apicraft_http::tokens_in(text))
                .map(|(kind, value)| (format!("oauth2:{kind}"), value)),
        );
        if let Some(guard) = &guard {
            let mut cookies = guard.cookies.clone();
            cookies.extend(labelled(&report.cookies));
            if response.stream.is_some() {
                cookies.extend(guard.secrets.iter().cloned());
                cookies.extend(guard.chosen.iter().cloned());
                cookies.extend(report.tokens.iter().cloned());
            }
            hidden = Some(Redactor::new(&cookies));
        }
        let shown = hidden.as_ref().map(|hidden| {
            let mut shown = response.clone();
            hidden.clean_response(&mut shown);
            shown.headers = hidden.clean_headers(&response.headers);
            shown.final_url = hidden.clean(&response.final_url);
            shown
        });
        // The response as received, for later requests alone.
        let raw = hidden
            .as_ref()
            .map(|hidden| (hidden, ResponseView::of(&response)));
        let shown = shown.as_ref().unwrap_or(&response);

        let view = ResponseView::of(shown);
        for kv in request.post_response_vars.iter().filter(|kv| kv.enabled) {
            let expr = kv.value.trim();
            let value = if expr.starts_with("res.") || expr == "res" {
                resolve_response_value(expr, &view).map(|clean| {
                    // Kept as it is only when the session recognises it on its own: a short
                    // value is known by the header it came in.
                    raw.as_ref()
                        .and_then(|(hidden, raw)| {
                            resolve_response_value(expr, raw)
                                .filter(|value| hidden.clean(value) == clean)
                        })
                        .unwrap_or(clean)
                })
            } else {
                Some(interpolate(expr, &vars))
            };
            if let Some(v) = value {
                ctx.vars.insert(kv.key.clone(), v);
            }
        }

        ctx.response = Some(ScriptResponse {
            status: shown.status,
            headers: shown.headers.clone(),
            body: shown.body.clone(),
            duration_ms: shown.duration_ms,
        });
        for script in &self.post_scripts {
            run_masked(
                hidden.as_ref(),
                Phase::PostResponse,
                script,
                &mut ctx,
                &mut report,
            );
        }

        let mut vars_after = self.variables(&ctx.vars, &ctx.env);
        if let Some(hidden) = &hidden {
            for value in vars_after.values_mut() {
                *value = hidden.clean(value);
            }
        }
        report.assertions = evaluate_assertions(&request.assertions, &view, &vars_after);

        for script in &self.test_scripts {
            run_masked(hidden.as_ref(), Phase::Tests, script, &mut ctx, &mut report);
        }

        if response.stream.is_some_and(|s| s.end == StreamEnd::Broken) {
            report.error = Some(String::from("the connection broke before the stream ended"));
        }
        if prepared.socket.is_some() && response.stream.is_none() {
            let hint = if (300..400).contains(&response.status) {
                "; a WebSocket does not follow redirects"
            } else {
                ""
            };
            report.error = Some(format!(
                "the server did not open a WebSocket: it answered {}{hint}",
                response.status
            ));
        }
        report.response = Some(shown.clone());
        RunResult {
            report,
            runtime_vars: ctx.vars,
            env_vars: ctx.env,
            cancelled: false,
        }
    }
}

/// The texts of `response` that may each be JSON: its body, or the data of its events, or its
/// messages.
fn received_texts(response: &HttpResponse) -> Vec<Cow<'_, str>> {
    match response.stream.map(|s| s.kind) {
        None => vec![Cow::Borrowed(&response.body)],
        Some(StreamKind::Events) => parse_events(&response.body)
            .into_iter()
            .map(|event| Cow::Owned(event.data))
            .collect(),
        Some(StreamKind::Messages) => {
            serde_json::from_str::<Vec<serde_json::Value>>(&response.body)
                .unwrap_or_default()
                .into_iter()
                .map(|message| match message {
                    serde_json::Value::String(text) => Cow::Owned(text),
                    other => Cow::Owned(other.to_string()),
                })
                .collect()
        }
    }
}

/// A finished run, and the runtime variables that were kept from it.
struct Held {
    done: RunResult,
    held: Vec<String>,
}

/// Replaces the values in `vars` that `hidden` knows, and returns the real ones with what stands
/// in for them.
fn mask_vars(
    hidden: &Redactor,
    vars: &mut BTreeMap<String, String>,
) -> Vec<(String, String, String)> {
    let mut real = Vec::new();
    for (name, value) in vars {
        let shown = hidden.clean(value);
        if shown != *value {
            real.push((name.clone(), std::mem::replace(value, shown.clone()), shown));
        }
    }
    real
}

/// Puts back the real values of the variables a script left alone.
fn unmask_vars(vars: &mut BTreeMap<String, String>, real: Vec<(String, String, String)>) {
    for (name, value, shown) in real {
        if let Some(now) = vars.get_mut(&name)
            && *now == shown
        {
            *now = value;
        }
    }
}

/// Runs `script`, with the values that `hidden` knows replaced in the variables it reads.
fn run_masked(
    hidden: Option<&Redactor>,
    phase: Phase,
    script: &str,
    ctx: &mut ScriptContext,
    report: &mut RunReport,
) {
    let real = hidden.map(|h| (mask_vars(h, &mut ctx.vars), mask_vars(h, &mut ctx.env)));
    let out = run_script(phase, script, ctx);
    if let Some((vars, env)) = real {
        unmask_vars(&mut ctx.vars, vars);
        unmask_vars(&mut ctx.env, env);
    }
    report.logs.extend(out.logs);
    report.tests.extend(out.tests);
    if let Some(e) = out.error {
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
