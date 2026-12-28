//! OAuth 2: gets, keeps and refreshes the tokens that `auth:oauth2` requests are sent with.
//!
//! Tokens are kept with the secrets of the collection, under a name no variable can have, for
//! each environment. A token belongs to the settings it was granted for, and is stored under both:
//! when the address of the server, the client or the scope changes, it is not used any more, its
//! refresh token is never sent to the new address, and a new token does not replace it.
//!
//! Token requests obey the same rules as any other request: secrets limited to hosts, and the
//! agent policy. They follow no redirect and use no cookies.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apicraft_core::{
    AuthConfig, BruRequest, HttpMethod, KeyValue, OAuth2, RequestBody, interpolate,
    unresolved_variables,
};
use apicraft_http::{
    CookieOrigin, HttpError, HttpTransport, PreparedRequest, SendHooks, TokenGrant, base64_url,
    basic_client, code_challenge, form, sha256, with_query,
};
use serde::{Deserialize, Serialize};

use crate::activity::PolicyOutcome;
use crate::agent::BLOCKED;
use crate::{EngineError, Live, RunPlan, SecretStore};

mod loopback;

use loopback::Loopback;

/// The start of the names tokens are stored under. No variable may have such a name.
pub(crate) const PREFIX: &str = "$oauth2.";
/// The variable the token of a request is filled in from.
const TOKEN_VAR: &str = "$oauth2.token";
/// How long one APICraft waits for another that is getting a token.
const LOCK_WAIT: Duration = Duration::from_secs(75);
/// How long a person may take to sign in.
const SIGN_IN_WAIT: Duration = Duration::from_secs(300);

type Vars = BTreeMap<String, String>;

/// Shows a web address to the user.
pub type Browser = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The browser of a session; none until the program that made the session gives it one.
#[derive(Clone)]
pub(crate) struct SessionBrowser(pub Browser);

impl Default for SessionBrowser {
    fn default() -> Self {
        Self(Arc::new(|_| {
            Err(String::from("this program does not open a browser"))
        }))
    }
}

impl fmt::Debug for SessionBrowser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionBrowser")
    }
}

/// Opens addresses in the user's browser.
#[must_use]
pub fn system_browser() -> Browser {
    Arc::new(|address| {
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("rundll32", &["url.dll,FileProtocolHandler"])
        } else if cfg!(target_os = "macos") {
            ("open", &[])
        } else {
            ("xdg-open", &[])
        };
        let mut child = std::process::Command::new(program)
            .args(args)
            .arg(address)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        std::thread::spawn(move || child.wait());
        Ok(())
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A stored token.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Token {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
    /// Seconds since the Unix epoch; none when the server gave no end.
    expires_at: Option<u64>,
    /// When to stop using it: a little earlier, so it does not expire on its way.
    renew_at: Option<u64>,
    /// The settings it was granted for.
    settings: String,
}

/// Leaves the tokens out.
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token").finish_non_exhaustive()
    }
}

impl Token {
    fn of(grant: TokenGrant, settings: &str, before: Option<&Self>) -> Self {
        let now = now();
        let end = grant.expires_in.map(|secs| now.saturating_add(secs));
        let early = grant.expires_in.map_or(0, |secs| (secs / 4).min(30));
        Self {
            access_token: grant.access_token,
            // A refresh may leave out what stays the same.
            refresh_token: grant
                .refresh_token
                .or_else(|| before?.refresh_token.clone()),
            id_token: grant.id_token.or_else(|| before?.id_token.clone()),
            scope: grant.scope.or_else(|| before?.scope.clone()),
            expires_at: end,
            renew_at: end.map(|end| end - early),
            settings: settings.to_string(),
        }
    }

    fn is_over(&self) -> bool {
        self.renew_at.is_some_and(|at| at <= now())
    }

    /// Its secret values, by name.
    pub(crate) fn values(&self, id: &str) -> Vec<(String, String)> {
        [
            ("access_token", Some(&self.access_token)),
            ("refresh_token", self.refresh_token.as_ref()),
            ("id_token", self.id_token.as_ref()),
        ]
        .into_iter()
        .filter_map(|(kind, value)| Some((format!("oauth2:{id}:{kind}"), value?.clone())))
        .collect()
    }

    fn view(&self, id: &str, environment: &str) -> TokenView {
        TokenView {
            credentials_id: id.to_string(),
            settings: self.settings.clone(),
            environment: environment.to_string(),
            expires_at: self.expires_at,
            expired: self.is_over(),
            can_refresh: self.refresh_token.is_some(),
            outdated: false,
            scope: self.scope.clone(),
            warning: None,
        }
    }
}

/// The name a token is stored under, after [`PREFIX`]. The settings hold no dot.
fn stored_name(id: &str, settings: &str) -> String {
    if settings.is_empty() {
        // The oldest names have none.
        return id.to_string();
    }
    format!("{settings}.{id}")
}

/// The settings and the id in a [`stored_name`].
fn name_parts(name: &str) -> (&str, &str) {
    match name.split_once('.') {
        Some((settings, id)) if KINDS.iter().any(|kind| settings.starts_with(kind)) => {
            (settings, id)
        }
        _ => ("", name),
    }
}

/// What a sign-in's settings start with, and those of a token fetched without a person. It keeps
/// the second from ever replacing the first.
const KINDS: [&str; 2] = ["sign-in-", "client-"];

/// Whether `settings` end with a SHA-256. Older versions used a hash for which other settings with
/// the same result can be made up, so their tokens are not used any more.
fn is_current(settings: &str) -> bool {
    let hash = KINDS.iter().find_map(|kind| settings.strip_prefix(kind));
    hash.is_some_and(|h| h.len() == 43)
}

/// The id and the token stored under `name`; none when it is damaged or of an older version.
fn read_stored(name: &str, text: &str) -> Option<(String, Token)> {
    let (settings, id) = name_parts(name);
    if !is_current(settings) {
        return None;
    }
    let token: Token = serde_json::from_str(text).ok()?;
    (token.settings == settings).then(|| (id.to_string(), token))
}

/// What a stored secret named `key` hides: the tokens in it, if it is one.
pub(crate) fn hidden_values(key: String, value: String) -> Vec<(String, String)> {
    match key.strip_prefix(PREFIX) {
        Some(name) => match read_stored(name, &value) {
            Some((id, token)) => token.values(&id),
            None => serde_json::from_str::<Token>(&value)
                // Not the settings: a label is shown to agents and written into snapshots.
                .map(|token| token.values(name_parts(name).1))
                .unwrap_or_default(),
        },
        None => vec![(key, value)],
    }
}

/// A stored token, without its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenView {
    pub credentials_id: String,
    /// Tells apart the tokens with the same id. Left out of output: it is made from the settings.
    #[serde(skip)]
    pub settings: String,
    pub environment: String,
    /// Seconds since the Unix epoch.
    pub expires_at: Option<u64>,
    pub expired: bool,
    pub can_refresh: bool,
    /// An older version stored it, and it is not used any more: get a new one, or forget it.
    pub outdated: bool,
    pub scope: Option<String>,
    /// Why the token could not be stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// The tokens of one environment. Clones share them.
#[derive(Clone, Default)]
pub struct TokenStore {
    secrets: SecretStore,
    environment: String,
    unsaved: Unsaved,
}

/// Tokens that could not be stored, by environment and [`stored_name`]. A server may accept a
/// refresh token only once, so losing its answer would lose the login.
pub(crate) type Unsaved = Arc<Mutex<BTreeMap<(String, String), Token>>>;

/// Leaves the values out.
impl fmt::Debug for TokenStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenStore").finish_non_exhaustive()
    }
}

fn locked(unsaved: &Unsaved) -> MutexGuard<'_, BTreeMap<(String, String), Token>> {
    unsaved.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The secret values of tokens that could not be stored.
pub(crate) fn unsaved_values(unsaved: &Unsaved) -> Vec<(String, String)> {
    locked(unsaved)
        .iter()
        .flat_map(|((_, name), token)| {
            let id = name.split_once('.').map_or(name.as_str(), |(_, id)| id);
            token.values(id)
        })
        .collect()
}

impl TokenStore {
    pub(crate) fn new(secrets: SecretStore, environment: &str, unsaved: Unsaved) -> Self {
        Self {
            secrets,
            environment: environment.to_string(),
            unsaved,
        }
    }

    fn key(&self, name: &str) -> (String, String) {
        (self.environment.clone(), name.to_string())
    }

    fn get(&self, id: &str, settings: &str) -> Result<Option<Token>, String> {
        let name = stored_name(id, settings);
        if let Some(token) = locked(&self.unsaved).get(&self.key(&name)) {
            return Ok(Some(token.clone()));
        }
        self.secrets.refresh();
        if let Some(why) = self.secrets.problem() {
            return Err(why);
        }
        let text = (self.secrets.reserved(&self.environment, PREFIX)).remove(&name);
        Ok(text.and_then(|t| Some(read_stored(&name, &t)?.1)))
    }

    /// Keeps `token`, and returns why it lasts only as long as this session, if so.
    fn put(&self, id: &str, token: &Token) -> Option<String> {
        let name = stored_name(id, &token.settings);
        let stored = serde_json::to_string(token)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                self.secrets
                    .update(
                        &self.environment,
                        &[(format!("{PREFIX}{name}"), text)],
                        &self.outdated(id),
                    )
                    .map_err(|e| e.to_string())
            });
        match stored {
            Ok(()) => {
                locked(&self.unsaved).remove(&self.key(&name));
                None
            }
            Err(why) => {
                locked(&self.unsaved).insert(self.key(&name), token.clone());
                Some(format!(
                    "the token could not be stored and is lost when APICraft closes: {why}"
                ))
            }
        }
    }

    /// The names under which older versions stored tokens called `id`.
    fn outdated(&self, id: &str) -> Vec<String> {
        let stored = self.secrets.reserved(&self.environment, PREFIX);
        stored
            .into_keys()
            .filter(|name| {
                let (settings, of) = name_parts(name);
                of == id && !is_current(settings)
            })
            .map(|name| format!("{PREFIX}{name}"))
            .collect()
    }

    /// The tokens of the environment as last read, by id. Those of older versions come last.
    #[must_use]
    pub fn list(&self) -> Vec<TokenView> {
        let stored = self.secrets.reserved(&self.environment, PREFIX);
        let mut tokens: BTreeMap<(String, String), Token> = stored
            .iter()
            .filter_map(|(name, text)| read_stored(name, text))
            .map(|(id, token)| ((id, token.settings.clone()), token))
            .collect();
        for ((environment, name), token) in locked(&self.unsaved).iter() {
            if *environment == self.environment
                && let Some((settings, id)) = name.split_once('.')
            {
                tokens.insert((id.to_string(), settings.to_string()), token.clone());
            }
        }
        let old = stored.iter().filter_map(|(name, text)| {
            let (settings, id) = name_parts(name);
            let token: Token = serde_json::from_str(text).ok()?;
            (!is_current(settings)).then(|| TokenView {
                settings: settings.to_string(),
                expired: true,
                can_refresh: false,
                outdated: true,
                ..token.view(id, &self.environment)
            })
        });
        tokens
            .iter()
            .map(|((id, _), token)| token.view(id, &self.environment))
            .chain(old)
            .collect()
    }

    /// Forgets the tokens called `id`, or only the one granted for `settings`; the server is not
    /// told.
    ///
    /// # Errors
    /// Fails when the store cannot be changed.
    pub fn forget(&self, id: &str, settings: Option<&str>) -> Result<(), EngineError> {
        // Not while a refresh is under way, which would bring it back.
        let _lock = self.secrets.lock_tokens(LOCK_WAIT)?;
        let wanted = |name: &str| match settings {
            Some(settings) => name == stored_name(id, settings),
            None => name_parts(name).1 == id,
        };
        locked(&self.unsaved).retain(|(env, name), _| *env != self.environment || !wanted(name));
        let stored = self.secrets.reserved(&self.environment, PREFIX);
        for name in stored.keys().filter(|name| wanted(name)) {
            self.secrets
                .remove(&self.environment, &format!("{PREFIX}{name}"))?;
        }
        Ok(())
    }
}

/// The three requests of OAuth 2.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    SignIn,
    Token,
    Refresh,
}

impl Step {
    /// Its name in `auth:oauth2:additional_params:<name>:<part>`.
    fn name(self) -> &'static str {
        match self {
            Self::SignIn => "auth_req",
            Self::Token => "access_token_req",
            Self::Refresh => "refresh_token_req",
        }
    }
}

fn pair(key: &str, value: &str) -> (String, String) {
    (key.to_string(), value.to_string())
}

fn needs_basic(oauth: &OAuth2) -> bool {
    oauth.credentials_placement == "basic_auth_header"
}

/// `step` as a request whose texts still hold variables. The client's secret is not in the
/// sign-in address.
fn template(oauth: &OAuth2, step: Step) -> BruRequest {
    let kv = |key: &str, value: &str| KeyValue::new(key, value, true);
    let extra = |part: &str| -> Vec<KeyValue> {
        let place = format!("{}:{part}", step.name());
        oauth.params(&place).cloned().collect()
    };
    let mut out = BruRequest {
        url: String::from(match step {
            Step::SignIn => &oauth.authorization_url,
            Step::Refresh if !oauth.refresh_token_url.trim().is_empty() => &oauth.refresh_token_url,
            Step::Token | Step::Refresh => &oauth.access_token_url,
        }),
        ..BruRequest::default()
    };
    out.query_params = extra("queryparams");
    let scope = (!oauth.scope.trim().is_empty()).then(|| kv("scope", &oauth.scope));
    if step == Step::SignIn {
        out.query_params.push(kv("client_id", &oauth.client_id));
        out.query_params.extend(scope);
        return out;
    }
    out.method = HttpMethod::Post;
    out.headers = extra("headers");
    let mut fields = extra("body");
    if step == Step::Token && !oauth.is_authorization_code() {
        fields.extend(scope);
    }
    out.body = RequestBody::FormUrlEncoded(fields);
    out.auth = AuthConfig::Basic {
        username: oauth.client_id.clone(),
        password: oauth.client_secret.clone(),
    };
    out
}

/// Every text of `oauth` that may hold a `{{variable}}`.
pub(crate) fn variable_text(oauth: &OAuth2) -> String {
    let mut steps = vec![Step::Token, Step::Refresh];
    if oauth.is_authorization_code() {
        steps.push(Step::SignIn);
    }
    steps
        .into_iter()
        .map(|step| crate::run::variable_text(&template(oauth, step)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Token requests stay on the address in the settings, and have no cookies.
struct NoRedirect<'a> {
    live: &'a Live,
}

impl SendHooks for NoRedirect<'_> {
    fn allow_redirect(&self, _: &PreparedRequest, _: bool) -> Result<(), String> {
        Err(String::from(
            "the server answered with a redirect; use the address it leads to",
        ))
    }

    fn cookie_header(&self, _: &CookieOrigin) -> Option<String> {
        None
    }

    fn store_cookies(&self, _: &CookieOrigin, _: &[String]) {}

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.live.cancel)
    }
}

/// A token that a request can use.
pub(crate) struct Ready {
    token: Token,
    id: String,
    /// What the user should know about it.
    pub warning: Option<String>,
}

impl Ready {
    /// The tokens, to hide them.
    pub fn values(&self) -> Vec<(String, String)> {
        self.token.values(&self.id)
    }

    /// Puts the token into `request`, and its value into `vars`.
    ///
    /// # Errors
    /// Fails when the settings ask for an id token and there is none.
    pub fn apply(
        &self,
        oauth: &OAuth2,
        request: &mut BruRequest,
        vars: &mut Vars,
    ) -> Result<(), String> {
        let value = if oauth.token_source == "id_token" {
            self.token.id_token.as_ref().ok_or_else(|| {
                String::from("OAuth 2: the server gave no id token (add openid to the scope)")
            })?
        } else {
            &self.token.access_token
        };
        vars.insert(String::from(TOKEN_VAR), value.clone());
        vars.insert(
            format!("{PREFIX}{}.access_token", self.id),
            self.token.access_token.clone(),
        );
        place(oauth, request);
        Ok(())
    }
}

/// Adds the header or parameter that holds the token, as a variable, to `request`.
pub(crate) fn place(oauth: &OAuth2, request: &mut BruRequest) {
    let value = format!("{{{{{TOKEN_VAR}}}}}");
    if oauth.token_placement == "url" {
        let key = match oauth.token_query_key.trim() {
            "" => "access_token",
            key => key,
        };
        let param = KeyValue::new(key, value, true);
        request.query_params.push(param);
    } else {
        let value = format!("{} {value}", oauth.token_header_prefix);
        let header = KeyValue::new("Authorization", value.trim(), true);
        request.headers.push(header);
    }
    request.auth = AuthConfig::None;
}

/// Gets the tokens of a request, with the variables the request reads.
pub(crate) struct Sender<'a> {
    pub plan: &'a RunPlan,
    pub runtime: &'a Vars,
    pub env: &'a Vars,
    /// What the policy and a person said about the token requests.
    pub policy: RefCell<PolicyOutcome>,
}

/// The settings of the open request with their variables filled in.
struct Filled {
    request: BruRequest,
    vars: Vars,
}

impl Filled {
    fn text(&self, text: &str) -> String {
        interpolate(text, &self.vars).trim().to_string()
    }

    fn pairs(&self, items: &[KeyValue]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|kv| (self.text(&kv.key), interpolate(&kv.value, &self.vars)))
            .collect()
    }

    fn address(&self, more: &[(String, String)]) -> Result<String, String> {
        let url = self.text(&self.request.url);
        let mut query = self.pairs(&self.request.query_params);
        query.extend_from_slice(more);
        with_query(&url, &query).ok_or_else(|| {
            if url.is_empty() {
                String::from("OAuth 2: the address of the authorization server is empty")
            } else {
                String::from(
                    "OAuth 2: the address of the authorization server is not a web address",
                )
            }
        })
    }

    /// The token request, with `fields` that are not in the settings.
    fn prepared(
        &self,
        oauth: &OAuth2,
        fields: &[(String, String)],
    ) -> Result<PreparedRequest, String> {
        let mut headers = vec![
            pair("Content-Type", "application/x-www-form-urlencoded"),
            pair("Accept", "application/json"),
        ];
        headers.extend(self.pairs(&self.request.headers));
        let mut body = fields.to_vec();
        let (id, secret) = (self.text(&oauth.client_id), self.text(&oauth.client_secret));
        if needs_basic(oauth) && !secret.is_empty() {
            headers.push(pair("Authorization", &basic_client(&id, &secret)));
        } else {
            body.push(pair("client_id", &id));
            if !secret.is_empty() {
                body.push(pair("client_secret", &secret));
            }
        }
        if let RequestBody::FormUrlEncoded(more) = &self.request.body {
            body.extend(self.pairs(more));
        }
        Ok(PreparedRequest {
            method: HttpMethod::Post,
            url: self.address(&[])?,
            headers,
            body: form(&body).into_bytes(),
            socket: None,
        })
    }
}

impl Sender<'_> {
    fn fill(&self, oauth: &OAuth2, step: Step) -> Result<Filled, String> {
        let request = BruRequest {
            pre_request_vars: self.plan.request.pre_request_vars.clone(),
            ..template(oauth, step)
        };
        let vars = self.plan.secrets.fill(
            &request,
            self.runtime,
            self.env,
            [&self.plan.runtime_vars, &self.plan.env_vars],
            None,
            |runtime, env| self.plan.variables(runtime, env),
        )?;
        let missing = unresolved_variables(&crate::run::variable_text(&request), &vars);
        if !missing.is_empty() {
            return Err(format!("OAuth 2: no value for {}", missing.join(", ")));
        }
        Ok(Filled { request, vars })
    }

    /// Identifies the settings a token is granted for. The secret may change; the login stays.
    /// Extra parameters count as they are written, because some are made anew for each request.
    fn settings(&self, oauth: &OAuth2) -> Result<String, String> {
        let token = self.fill(oauth, Step::Token)?;
        let mut parts = vec![
            oauth.grant_type.clone(),
            token.text(&oauth.access_token_url),
            token.text(&oauth.refresh_token_url),
            token.text(&oauth.client_id),
            token.text(&oauth.scope),
        ];
        if oauth.is_authorization_code() {
            parts.push(token.text(&oauth.authorization_url));
        }
        for block in &oauth.additional_params {
            for kv in block.params.iter().filter(|kv| kv.enabled) {
                parts.push(format!("{} {}={}", block.place, kv.key, kv.value));
            }
        }
        let [sign_in, client] = KINDS;
        let kind = if oauth.is_authorization_code() {
            sign_in
        } else {
            client
        };
        // As JSON, so that no two lists of parts have the same text.
        let text = serde_json::to_string(&parts).map_err(|e| e.to_string())?;
        Ok(format!("{kind}{}", sha256(&text)))
    }

    /// Sends a token request, in agent mode under the policy.
    fn request(
        &self,
        oauth: &OAuth2,
        step: Step,
        fields: &[(String, String)],
        transport: &dyn HttpTransport,
    ) -> Result<TokenGrant, String> {
        let request = self.fill(oauth, step)?.prepared(oauth, fields)?;
        self.plan.secrets.check(&request)?;
        if let Some(guard) = &self.plan.guard {
            let mut guard = guard.clone();
            guard.hide_named(self.runtime.iter().chain(self.env));
            let origin = format!("OAuth 2 token for {}", self.plan.origin());
            let mut policy = self.policy.borrow_mut();
            match guard.check(&request, &origin) {
                Ok(approval) => policy.approvals.extend(approval),
                Err(why) => {
                    let method = request.method.as_http_verb().to_string();
                    policy.request = Some((method, request.url));
                    policy.blocked = Some(format!("OAuth 2 token: {why}"));
                    return Err(format!("the token request is {BLOCKED}{why}"));
                }
            }
        }
        let response = transport
            .send_with(
                &request,
                &NoRedirect {
                    live: &self.plan.live,
                },
            )
            .map_err(|e| match e {
                HttpError::Refused(why) => format!("the token request failed: {why}"),
                other => format!("the token request failed: {other}"),
            })?;
        // A server may repeat what it was sent.
        let mut sent = fields.to_vec();
        sent.retain(|(name, _)| !matches!(name.as_str(), "grant_type" | "redirect_uri"));
        let basic = request
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .filter_map(|(_, value)| value.strip_prefix("Basic "));
        sent.extend(basic.map(|value| pair("client_secret", value)));
        let hidden = self.hidden(oauth, step, sent);
        TokenGrant::read(response.status, &response.body, |text| hidden.clean(text))
            .map_err(|why| format!("the authorization server refused: {}", hidden.clean(&why)))
    }

    /// Hides `sent`, the client's secret and every secret the plan knows.
    fn hidden(&self, oauth: &OAuth2, step: Step, sent: Vec<(String, String)>) -> crate::Redactor {
        let mut values = sent;
        if let Ok(filled) = self.fill(oauth, step) {
            values.push(pair("client_secret", &filled.text(&oauth.client_secret)));
        }
        values.extend(self.plan.tokens.secrets.all());
        values.extend(self.plan.dotenv.clone());
        values.extend_from_slice(self.plan.secrets.given());
        crate::Redactor::new(&values)
    }

    fn keep(&self, oauth: &OAuth2, token: Token) -> Ready {
        let id = oauth.credentials().to_string();
        let warning = self.plan.tokens.put(&id, &token);
        Ready { token, id, warning }
    }

    /// Gets a token without a person.
    fn fetch(
        &self,
        oauth: &OAuth2,
        settings: &str,
        transport: &dyn HttpTransport,
    ) -> Result<Ready, String> {
        let fields = [pair("grant_type", &oauth.grant_type)];
        let grant = self.request(oauth, Step::Token, &fields, transport)?;
        Ok(self.keep(oauth, Token::of(grant, settings, None)))
    }

    /// The token of `oauth`, new or refreshed if need be. Never asks a person to sign in.
    pub fn ready(&self, oauth: &OAuth2, transport: &dyn HttpTransport) -> Result<Ready, String> {
        check_grant(oauth)?;
        let id = oauth.credentials().to_string();
        let settings = self.settings(oauth)?;
        let stored = || self.plan.tokens.get(&id, &settings);
        let use_now = |token: Token| Ready {
            token,
            id: id.clone(),
            warning: None,
        };
        if let Some(token) = stored()?.filter(|t| !t.is_over()) {
            return Ok(use_now(token));
        }

        // One at a time, also across processes: whoever waited uses the token the other got.
        let _lock = self.plan.tokens.lock()?;
        let old = stored()?;
        if let Some(token) = old.clone().filter(|t| !t.is_over()) {
            return Ok(use_now(token));
        }
        let alone = !oauth.is_authorization_code() && oauth.auto_fetch_token;
        if let Some(old) = &old
            && oauth.auto_refresh_token
            && let Some(refresh_token) = &old.refresh_token
        {
            let fields = [
                pair("grant_type", "refresh_token"),
                pair("refresh_token", refresh_token),
            ];
            match self.request(oauth, Step::Refresh, &fields, transport) {
                Ok(grant) => return Ok(self.keep(oauth, Token::of(grant, &settings, Some(old)))),
                // A person who said no to one token request is not asked for another.
                Err(_) if alone && self.policy.borrow().blocked.is_none() => {}
                Err(why) => {
                    return Err(format!(
                        "the OAuth 2 token has expired and was not refreshed: {why}. The login is \
                         kept: try again, or sign in again if the server no longer accepts it"
                    ));
                }
            }
        }
        if alone {
            return self.fetch(oauth, &settings, transport);
        }
        let what = if old.is_some() {
            "the OAuth 2 token has expired"
        } else {
            "there is no OAuth 2 token for this environment"
        };
        Err(format!(
            "{what}: get one in the request's Auth tab, or with `apicraft-cli oauth <collection> \
             login <request>`"
        ))
    }

    /// The token of `oauth` if it can be used now, without asking a server.
    pub fn stored(&self, oauth: &OAuth2) -> Option<Ready> {
        let id = oauth.credentials().to_string();
        let settings = self.settings(oauth).ok()?;
        let token = self.plan.tokens.get(&id, &settings).ok()??;
        (!token.is_over()).then_some(Ready {
            token,
            id,
            warning: None,
        })
    }

    /// Gets a new token, with the help of a person for the authorization code grant.
    fn login(
        &self,
        oauth: &OAuth2,
        browser: &Browser,
        cancelled: &AtomicBool,
        transport: &dyn HttpTransport,
    ) -> Result<Ready, String> {
        check_grant(oauth)?;
        let settings = self.settings(oauth)?;
        if !oauth.is_authorization_code() {
            let _lock = self.plan.tokens.lock()?;
            return self.fetch(oauth, &settings, transport);
        }

        let filled = self.fill(oauth, Step::SignIn)?;
        // What is missing for the last step should show before the person signs in.
        self.fill(oauth, Step::Token)?.prepared(oauth, &[])?;
        let loopback = Loopback::bind(&filled.text(&oauth.callback_url))?;
        let state = random()?;
        let verifier = random()?;
        let mut query = vec![
            pair("response_type", "code"),
            pair("redirect_uri", loopback.address()),
            pair("state", &state),
        ];
        if oauth.pkce {
            query.push(pair("code_challenge", &code_challenge(&verifier)));
            query.push(pair("code_challenge_method", "S256"));
        }
        let address = filled.address(&query)?;
        self.plan.secrets.check(&PreparedRequest {
            method: HttpMethod::Get,
            url: address.clone(),
            headers: Vec::new(),
            body: Vec::new(),
            socket: None,
        })?;
        browser(&address).map_err(|why| format!("the browser could not be opened: {why}"))?;
        let hidden = self.hidden(oauth, Step::Token, Vec::new());
        let code = loopback.wait(&state, SIGN_IN_WAIT, cancelled, |text| hidden.clean(text))?;

        let mut fields = vec![
            pair("grant_type", "authorization_code"),
            pair("code", &code),
            pair("redirect_uri", loopback.address()),
        ];
        if oauth.pkce {
            fields.push(pair("code_verifier", &verifier));
        }
        let _lock = self.plan.tokens.lock()?;
        let grant = self.request(oauth, Step::Token, &fields, transport)?;
        Ok(self.keep(oauth, Token::of(grant, &settings, None)))
    }
}

impl TokenStore {
    fn lock(&self) -> Result<Option<std::fs::File>, String> {
        self.secrets
            .lock_tokens(LOCK_WAIT)
            .map_err(|e| e.to_string())
    }
}

/// The token kept for the request of `plan`, as last read, also when it has expired. Without one,
/// a token an older version stored under the same name, so that a person can forget it.
pub(crate) fn kept(plan: &RunPlan) -> Option<TokenView> {
    let AuthConfig::OAuth2(oauth) = &plan.request.auth else {
        return None;
    };
    let sender = Sender {
        plan,
        runtime: &plan.runtime_vars,
        env: &plan.env_vars,
        policy: RefCell::default(),
    };
    let settings = sender.settings(oauth).ok()?;
    let mut tokens = plan.tokens.list();
    tokens.retain(|t| t.credentials_id == oauth.credentials());
    let own = tokens.iter().position(|t| t.settings == settings);
    let at = own.or_else(|| tokens.iter().position(|t| t.outdated))?;
    Some(tokens.swap_remove(at))
}

fn check_grant(oauth: &OAuth2) -> Result<(), String> {
    match oauth.grant_type.as_str() {
        "client_credentials" | "authorization_code" => Ok(()),
        other => Err(format!(
            "APICraft cannot use the OAuth 2 grant type '{other}', only client_credentials and \
             authorization_code"
        )),
    }
}

/// 256 random bits as text.
fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(base64_url(&bytes))
}

/// A login ready to execute: owned, so it can move to a worker thread.
#[derive(Clone)]
pub struct LoginPlan {
    pub(crate) plan: RunPlan,
    pub(crate) oauth: OAuth2,
    pub(crate) browser: Browser,
    cancelled: Arc<AtomicBool>,
}

impl fmt::Debug for LoginPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginPlan").finish_non_exhaustive()
    }
}

impl LoginPlan {
    pub(crate) fn new(plan: RunPlan, oauth: OAuth2, browser: Browser) -> Self {
        Self {
            plan,
            oauth,
            browser,
            cancelled: Arc::default(),
        }
    }

    /// Set to `true`, it ends the wait for a person.
    #[must_use]
    pub fn cancelled(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Gets a token and stores it.
    ///
    /// # Errors
    /// Why there is no new token; an earlier one is kept.
    pub fn execute(&self, transport: &dyn HttpTransport) -> Result<TokenView, String> {
        let sender = Sender {
            plan: &self.plan,
            runtime: &self.plan.runtime_vars,
            env: &self.plan.env_vars,
            policy: RefCell::default(),
        };
        let ready = sender.login(&self.oauth, &self.browser, &self.cancelled, transport)?;
        Ok(TokenView {
            warning: ready.warning,
            ..ready.token.view(&ready.id, &self.plan.tokens.environment)
        })
    }
}

#[cfg(test)]
mod tests;
