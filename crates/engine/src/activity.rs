//! The agent activity log: every command an agent ran, the requests it sent, what the policy and a
//! person decided about them, and the responses, so that one can be compared with the previous run.
//!
//! The log is a file, so it is stricter than what the agent is shown (see `mask`): besides every
//! value the session knows to be secret, it leaves out values that look like credentials by their
//! name or shape ([`LogMask`]). What is left out is not kept in any form, not even as a hash.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use apicraft_core::{is_secret_name, remove_secrets};
use apicraft_http::StreamEnd;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::{AgentDir, Approval};
use crate::store::write_private;
use crate::verify::{self, Change, Snapshot};
use crate::{EngineError, Redactor, RunReport};

/// The log is rotated past this size.
const LOG_MAX_BYTES: u64 = 1024 * 1024;
/// Longer response bodies are not kept for comparisons.
const RESPONSE_MAX_BYTES: usize = 256 * 1024;
/// How many responses are kept.
const RESPONSES_KEPT: usize = 200;
/// What stands in the log for a value that was left out.
const HIDDEN: &str = "[hidden]";
/// The longest argument or detail text in the log.
const TEXT_MAX: usize = 300;

/// A command an agent ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityEntry {
    pub at: u64,
    /// The name the agent gave itself, if any.
    pub agent: Option<String>,
    pub collection: Option<String>,
    pub environment: Option<String>,
    pub command: String,
    /// The arguments, without secrets and shortened.
    pub args: String,
    pub ok: bool,
    /// What happened: `GET https://… → 200`, or the error.
    pub detail: String,
    /// The requests the command sent or was refused to send, in order.
    pub requests: Vec<ActivityRequest>,
}

/// What became of an agent's request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    /// It got a response.
    Answered,
    /// It got none: a network error, a bad address.
    #[default]
    Failed,
    /// The policy or a person refused it, or a redirect it led to.
    Blocked,
}

/// One request of an agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityRequest {
    pub id: String,
    #[serde(serialize_with = "crate::slash::opt")]
    pub path: Option<PathBuf>,
    pub method: String,
    pub url: String,
    pub outcome: RequestOutcome,
    /// Why it was blocked or failed.
    pub reason: Option<String>,
    pub status: Option<u16>,
    /// The approvals a person gave: for the request, for its OAuth 2 token,
    /// and for redirects to other servers.
    pub approvals: Vec<PersonApproval>,
    /// Whether its response was kept, so `agent.compare` can use it.
    pub comparable: bool,
}

impl ActivityRequest {
    /// What became of it, in one line.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut out = match (self.outcome, self.status) {
            (RequestOutcome::Answered, Some(status)) => status.to_string(),
            (RequestOutcome::Answered, None) => String::from("answered"),
            (RequestOutcome::Failed, _) => String::from("failed"),
            (RequestOutcome::Blocked, _) => String::from("blocked"),
        };
        if let Some(reason) = &self.reason {
            out.push_str(&format!(": {reason}"));
        }
        if !self.approvals.is_empty() {
            out.push_str(" · approved by a person");
        }
        out
    }
}

/// A person let a request go out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonApproval {
    pub id: String,
    pub at: u64,
}

/// A request that has run and is not logged yet.
#[derive(Debug, Clone)]
pub(crate) struct FinishedRequest {
    request: ActivityRequest,
    response: Option<Snapshot>,
    /// How the response ended when it was a stream.
    end: Option<StreamEnd>,
}

impl FinishedRequest {
    /// `report` as the log needs it. Nothing is masked yet: that needs every secret the command
    /// turns up.
    pub(crate) fn of(report: &RunReport) -> Self {
        let (method, url) = match (&report.sent, &report.policy.request) {
            (Some(sent), _) => (sent.method.clone(), sent.url.clone()),
            (None, planned) => planned.clone().unwrap_or_default(),
        };
        let (outcome, reason) = match (&report.policy.blocked, &report.error) {
            (Some(why), _) => (RequestOutcome::Blocked, Some(why.clone())),
            (None, Some(why)) => (RequestOutcome::Failed, Some(why.clone())),
            (None, None) => (RequestOutcome::Answered, None),
        };
        let response = report
            .response
            .as_ref()
            .filter(|r| r.body.len() <= RESPONSE_MAX_BYTES)
            .map(|r| Snapshot {
                request: report.path.clone().unwrap_or_default(),
                status: r.status,
                content_type: None,
                body: Value::String(r.body.clone()),
                ignore: Vec::new(),
                taken_at: crate::agent::now_secs(),
            });
        Self {
            request: ActivityRequest {
                id: crate::agent::new_id(),
                path: report.path.clone(),
                method,
                url,
                outcome,
                reason,
                status: report.response.as_ref().map(|r| r.status),
                approvals: report
                    .policy
                    .approvals
                    .iter()
                    .map(|a| PersonApproval {
                        id: a.id.clone(),
                        at: a.decided_at.unwrap_or(a.created_at),
                    })
                    .collect(),
                comparable: false,
            },
            response,
            end: report
                .response
                .as_ref()
                .and_then(|r| r.stream)
                .map(|s| s.end),
        }
    }

    /// A request that was refused before it was put together.
    pub(crate) fn refused(path: &Path, method: &str, url: &str, why: &str) -> Self {
        Self {
            request: ActivityRequest {
                id: crate::agent::new_id(),
                path: Some(path.to_path_buf()),
                method: method.to_string(),
                url: url.to_string(),
                outcome: RequestOutcome::Blocked,
                reason: Some(why.to_string()),
                ..ActivityRequest::default()
            },
            response: None,
            end: None,
        }
    }
}

/// A response in the agent folder.
#[derive(Debug, Serialize, Deserialize)]
struct KeptResponse {
    /// The folder of the collection, so two collections with one name are not mixed up.
    root: PathBuf,
    environment: Option<String>,
    response: Snapshot,
}

/// One side of a comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComparedRun {
    pub id: String,
    pub at: u64,
    pub agent: Option<String>,
    pub status: u16,
}

/// The response of an agent's request compared with the previous one of the same request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunComparison {
    #[serde(serialize_with = "crate::slash::path")]
    pub request: PathBuf,
    pub environment: Option<String>,
    pub current: ComparedRun,
    /// None when this is the first run with a response.
    pub previous: Option<ComparedRun>,
    pub matches: bool,
    pub changes: Vec<Change>,
    /// How many values of the current response were left out of the log, so a change in them is
    /// not seen.
    pub hidden: usize,
}

/// Leaves out of the log what is or looks like a secret.
pub(crate) struct LogMask {
    redactor: Redactor,
    /// Every known secret value but the shortest and most ordinary, whatever its kind.
    known: BTreeSet<String>,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '~')
}

/// `8-4-4-4-12` hexadecimal digits.
fn is_uuid(word: &str) -> bool {
    word.len() == 36
        && word.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Whether `text` has a word too long and mixed to be anything but an id, a key or a token.
fn has_opaque_word(text: &str, shortest: usize) -> bool {
    text.split(|c| !is_word(c)).any(|word| {
        word.len() >= shortest
            && word.contains(|c: char| c.is_ascii_digit())
            && word.contains(|c: char| c.is_ascii_alphabetic())
    })
}

/// Already a placeholder, or a `{{variable}}`.
fn stands_for_a_secret(text: &str) -> bool {
    let inner = |open: &str, close: &str| {
        text.strip_prefix(open)
            .and_then(|t| t.strip_suffix(close))
            .is_some_and(|t| !t.contains(['{', '[', ']', '}']))
    };
    text == HIDDEN || inner("{{", "}}") || inner("[secret:", "]")
}

impl LogMask {
    pub(crate) fn new(redactor: Redactor, secrets: &[(String, String)]) -> Self {
        Self {
            redactor,
            known: secrets
                .iter()
                .map(|(_, value)| value.clone())
                .filter(|v| v.len() >= 3 && !matches!(v.as_str(), "true" | "false" | "null"))
                .collect(),
        }
    }

    /// `text`, which may be prose, a URL or code.
    pub(crate) fn text(&self, text: &str) -> String {
        let clean = remove_secrets(&self.redactor.clean(text));
        let mut out = String::with_capacity(clean.len());
        // The words between what separates values in a URL, a header or a list.
        for piece in clean.split_inclusive(|c: char| c.is_whitespace() || "/?&=;,\"'<>".contains(c))
        {
            let word =
                piece.trim_end_matches(|c: char| c.is_whitespace() || "/?&=;,\"'<>".contains(c));
            // Ids are often UUIDs, and a request without its id says little.
            let opaque = !is_uuid(word) && !word.contains("[secret:") && has_opaque_word(word, 20);
            if opaque || self.known.contains(word) {
                out.push_str(HIDDEN);
                out.push_str(&piece[word.len()..]);
            } else {
                out.push_str(piece);
            }
        }
        out
    }

    /// The text of a field in a response or in arguments.
    fn field(&self, text: &str) -> String {
        if stands_for_a_secret(text) {
            return text.to_string();
        }
        let one_word =
            !text.contains(char::is_whitespace) && !text.contains("://") && !text.starts_with('/');
        if self.known.contains(text) || (one_word && has_opaque_word(text, 16)) {
            return String::from(HIDDEN);
        }
        self.text(text)
    }

    /// Masks the values in `value`; all of them when it is a secret itself.
    fn value(&self, value: &mut Value, secret: bool) {
        match value {
            Value::Object(map) => {
                // `{"key": "password", "value": "…"}`
                let named = ["key", "name"]
                    .iter()
                    .filter_map(|k| map.get(*k).and_then(Value::as_str))
                    .any(is_secret_name)
                    || map.get("secret") == Some(&Value::Bool(true));
                for (key, v) in map {
                    // The kind of auth is no secret.
                    let inside = secret && !matches!(key.as_str(), "mode" | "type");
                    self.value(
                        v,
                        inside || is_secret_name(key) || (named && key == "value"),
                    );
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| self.value(v, secret)),
            Value::String(text) if secret => {
                if !text.is_empty() && !stands_for_a_secret(text) {
                    *text = String::from(HIDDEN);
                }
            }
            Value::String(text) => *text = self.field(text),
            Value::Number(n) if secret || self.known.contains(&n.to_string()) => {
                *value = Value::from(HIDDEN);
            }
            Value::Number(_) | Value::Bool(_) | Value::Null => {}
        }
    }

    /// The arguments of a command. Paths are kept as they are.
    fn args(&self, args: &Value) -> String {
        let mut args = args.clone();
        self.redactor.clean_output(&mut args);
        let paths: Vec<(&str, Value)> = ["path", "folder", "file", "files"]
            .into_iter()
            .filter_map(|key| args.get(key).map(|v| (key, v.clone())))
            .collect();
        self.value(&mut args, false);
        for (key, path) in paths {
            args[key] = path;
        }
        args.to_string()
    }

    /// `end` is how the body ended when it was a stream.
    fn body(&self, body: &Value, end: Option<StreamEnd>) -> Value {
        let mut body = match body.as_str() {
            Some(text) => verify::clean_body(text, end, &self.redactor),
            None => body.clone(),
        };
        match &mut body {
            // Not JSON: a page, a list of lines.
            Value::String(text) if text.contains(char::is_whitespace) => *text = self.text(text),
            other => self.value(other, false),
        }
        body
    }
}

fn hidden_values(value: &Value) -> usize {
    match value {
        Value::Object(map) => map.values().map(hidden_values).sum(),
        Value::Array(items) => items.iter().map(hidden_values).sum(),
        Value::String(text) => usize::from(text.contains(HIDDEN) || text.contains("[secret:")),
        _ => 0,
    }
}

pub(crate) fn shorten(text: &str) -> String {
    if text.chars().count() <= TEXT_MAX {
        return text.to_string();
    }
    let mut out: String = text.chars().take(TEXT_MAX).collect();
    out.push('…');
    out
}

/// A name an agent gives itself, on one line and not too long. None when nothing is left.
pub(crate) fn agent_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(80)
        .collect();
    let name = remove_secrets(name.trim());
    (!name.is_empty()).then_some(name)
}

impl AgentDir {
    fn activity_file(&self) -> PathBuf {
        self.path().join("activity.jsonl")
    }

    fn old_activity_file(&self) -> PathBuf {
        self.path().join("activity.old.jsonl")
    }

    fn responses_dir(&self) -> PathBuf {
        self.path().join("responses")
    }

    fn response_file(&self, id: &str) -> Result<PathBuf, EngineError> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(EngineError::InvalidArgs(format!("bad request id '{id}'")));
        }
        Ok(self.responses_dir().join(format!("{id}.json")))
    }

    /// Logs a command: `entry` with its texts as they are, and the requests it made.
    pub(crate) fn record(
        &self,
        mut entry: ActivityEntry,
        args: &Value,
        requests: Vec<FinishedRequest>,
        root: &Path,
        mask: &LogMask,
    ) {
        entry.args = shorten(&mask.args(args));
        entry.detail = shorten(&mask.text(&entry.detail));
        for FinishedRequest {
            mut request,
            response,
            end,
        } in requests
        {
            request.url = shorten(&mask.text(&request.url));
            request.reason = request.reason.map(|r| shorten(&mask.text(&r)));
            if let Some(mut response) = response {
                response.body = mask.body(&response.body, end);
                request.comparable = self.keep_response(
                    &request.id,
                    &KeptResponse {
                        root: root.to_path_buf(),
                        environment: entry.environment.clone(),
                        response,
                    },
                );
            }
            entry.requests.push(request);
        }
        self.log(&entry);
    }

    /// Whether the response could be written. The oldest ones make room.
    fn keep_response(&self, id: &str, kept: &KeptResponse) -> bool {
        let written = self.response_file(id).and_then(|file| {
            let text =
                serde_json::to_string(kept).map_err(|e| EngineError::Other(e.to_string()))?;
            write_private(&file, &text)
        });
        if written.is_err() {
            return false;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.responses_dir())
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        // Ids start with the time, so names sort by age.
        files.sort();
        for old in files.iter().rev().skip(RESPONSES_KEPT) {
            let _ = std::fs::remove_file(old);
        }
        true
    }

    fn kept_response(&self, id: &str) -> Option<KeptResponse> {
        let text = std::fs::read_to_string(self.response_file(id).ok()?).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Appends `entry` to the log (rotated past 1 MiB).
    fn log(&self, entry: &ActivityEntry) {
        let path = self.activity_file();
        if std::fs::create_dir_all(self.path()).is_err() {
            return;
        }
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
            let _ = std::fs::rename(&path, self.old_activity_file());
        }
        let Ok(line) = serde_json::to_string(entry) else {
            return;
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// The last `limit` entries, newest first.
    #[must_use]
    pub fn activity(&self, limit: usize) -> Vec<ActivityEntry> {
        let mut out = Vec::new();
        for file in [self.activity_file(), self.old_activity_file()] {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            out.extend(
                text.lines()
                    .rev()
                    .filter_map(|l| serde_json::from_str::<ActivityEntry>(l).ok())
                    .take(limit - out.len()),
            );
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Compares the response of the logged request `id` with that of the previous run of the
    /// same request in the same environment. `only` limits it to the collection at that folder.
    ///
    /// # Errors
    /// Fails when the response of `id` was not kept.
    pub(crate) fn compare(
        &self,
        id: &str,
        only: Option<&Path>,
    ) -> Result<RunComparison, EngineError> {
        let missing = || {
            EngineError::InvalidArgs(format!(
                "no response is kept for the agent request '{id}' (see agent.activity)"
            ))
        };
        self.response_file(id)?;
        let runs: Vec<(ComparedRun, Option<PathBuf>)> = self
            .activity(usize::MAX)
            .into_iter()
            .flat_map(|entry| {
                let (at, agent) = (entry.at, entry.agent);
                entry
                    .requests
                    .into_iter()
                    .rev()
                    .filter(|r| r.comparable)
                    .map(move |r| {
                        let run = ComparedRun {
                            id: r.id,
                            at,
                            agent: agent.clone(),
                            status: r.status.unwrap_or_default(),
                        };
                        (run, r.path)
                    })
            })
            .collect();
        let place = runs
            .iter()
            .position(|(run, _)| run.id == id)
            .ok_or_else(missing)?;
        let (current, path) = &runs[place];
        let kept = self
            .kept_response(id)
            .filter(|kept| only.is_none_or(|root| kept.root == root))
            .ok_or_else(missing)?;
        let previous = runs[place + 1..]
            .iter()
            .filter(|(_, p)| p == path)
            .find_map(|(run, _)| {
                self.kept_response(&run.id)
                    .filter(|p| p.root == kept.root && p.environment == kept.environment)
                    .map(|p| (run.clone(), p.response))
            });
        let changes = previous
            .as_ref()
            .map(|(_, before)| verify::changes(before, &kept.response))
            .unwrap_or_default();
        Ok(RunComparison {
            request: path.clone().unwrap_or_default(),
            environment: kept.environment,
            current: current.clone(),
            matches: previous.is_some() && changes.is_empty(),
            previous: previous.map(|(run, _)| run),
            changes,
            hidden: hidden_values(&kept.response.body),
        })
    }
}

/// What the policy and a person said about a run, for the log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyOutcome {
    /// Why the request, or a redirect it led to, was refused.
    pub blocked: Option<String>,
    /// What a person approved.
    pub approvals: Vec<Approval>,
    /// The method and address of what was refused before the request itself was put together:
    /// the request as written, or that for its OAuth 2 token.
    pub request: Option<(String, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mask(secrets: &[(&str, &str)]) -> LogMask {
        let secrets: Vec<(String, String)> = secrets
            .iter()
            .map(|(k, v)| (String::from(*k), String::from(*v)))
            .collect();
        LogMask::new(Redactor::new(&secrets), &secrets)
    }

    #[test]
    fn values_that_look_secret_are_left_out() {
        let mask = mask(&[("cookie:sid", "short-1")]);
        let mut value = json!({
            "id": 7,
            "name": "Ada",
            "access_token": "abc",
            "token_type": "bearer",
            "session": {"id": 12},
            "ref": "Zm9vYmFyMTIzNDU2Nzg5MA/x+y==",
            "sid": null,
            "echo": "short-1",
            "day": "2026-12-24T10:00:00Z",
            "next": "https://api.test/items?page=2&token=abc",
            "vars": [{"key": "password", "value": "x"}, {"key": "host", "value": "y"}],
        });
        mask.value(&mut value, false);
        assert_eq!(
            value,
            json!({
                "id": 7,
                "name": "Ada",
                "access_token": HIDDEN,
                "token_type": "bearer",
                "session": {"id": HIDDEN},
                "ref": HIDDEN,
                "sid": null,
                "echo": HIDDEN,
                "day": "2026-12-24T10:00:00Z",
                "next": "https://api.test/items?page=2&token=[removed]",
                "vars": [{"key": "password", "value": HIDDEN}, {"key": "host", "value": "y"}],
            })
        );
    }

    #[test]
    fn urls_keep_what_identifies_a_request() {
        let mask = mask(&[("cookie:sid", "short-1")]);
        for (from, to) in [
            (
                "https://api-v2.staging.example.com:8443/users/42?sort=name",
                "https://api-v2.staging.example.com:8443/users/42?sort=name",
            ),
            (
                "http://h/o/0b5c3c4e-1111-4222-8333-444455556666",
                "http://h/o/0b5c3c4e-1111-4222-8333-444455556666",
            ),
            (
                "http://h/reset/9f86d081884c7d659a2f?x=short-1",
                "http://h/reset/[hidden]?x=[hidden]",
            ),
        ] {
            assert_eq!(mask.text(from), to);
        }
    }

    #[test]
    fn arguments_keep_paths_and_variables() {
        let mask = mask(&[]);
        let args = json!({
            "path": "orders/create-order-for-customer-12345.bru",
            "vars": {"id": "42", "api_key": "abc"},
            "request": {"auth": {"mode": "bearer", "token": "{{token}}"}},
        });
        assert_eq!(
            mask.args(&args),
            json!({
                "path": "orders/create-order-for-customer-12345.bru",
                "vars": {"id": "42", "api_key": HIDDEN},
                "request": {"auth": {"mode": "bearer", "token": "{{token}}"}},
            })
            .to_string()
        );
    }

    #[test]
    fn the_log_reads_newest_first_and_across_a_rotation() {
        let dir = std::env::temp_dir().join(format!("apicraft_activity_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = AgentDir::new(dir.clone());
        let entry = |n: u64, detail: String| ActivityEntry {
            at: n,
            command: format!("c{n}"),
            detail,
            ..ActivityEntry::default()
        };
        log.log(&entry(0, "x".repeat(1100 * 1024)));
        log.log(&entry(1, String::new()));
        log.log(&entry(2, String::new()));
        let read = |limit| -> Vec<u64> { log.activity(limit).iter().map(|e| e.at).collect() };
        assert_eq!(read(2), [2, 1]);
        assert_eq!(read(9), [2, 1, 0]);
        // A line an earlier version wrote.
        let old = r#"{"at":3,"collection":null,"command":"c","args":"","ok":true,"detail":""}"#;
        assert!(serde_json::from_str::<ActivityEntry>(old).is_ok_and(|e| e.agent.is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_of_agents_are_one_short_line() {
        assert_eq!(
            agent_name("claude-code\n2.1").as_deref(),
            Some("claude-code 2.1")
        );
        assert_eq!(agent_name(" \t"), None);
        assert_eq!(agent_name(&"x".repeat(200)).map(|n| n.len()), Some(80));
    }
}
