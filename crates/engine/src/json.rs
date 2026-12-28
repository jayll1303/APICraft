//! The JSON control channel: a command id plus a JSON object of arguments in, JSON out. The CLI's
//! `exec` and the MCP server both speak it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use apicraft_core::{BruRequest, HttpMethod};
use apicraft_http::{HttpTransport, MAX_STREAM_COUNT, StreamLimits};
use serde_json::Value;

use crate::activity::{ActivityEntry, LogMask};
use crate::{CommandOutput, EngineCommand, EngineError, EngineSession, command_spec};

fn arg<'a>(args: &'a Value, name: &str) -> Option<&'a Value> {
    args.get(name).filter(|v| !v.is_null())
}

fn opt_str(args: &Value, name: &str) -> Result<Option<String>, EngineError> {
    match arg(args, name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(EngineError::InvalidArgs(format!(
            "'{name}' must be a string, got {other}"
        ))),
    }
}

fn req_str(args: &Value, name: &str) -> Result<String, EngineError> {
    opt_str(args, name)?
        .ok_or_else(|| EngineError::InvalidArgs(format!("missing required argument '{name}'")))
}

fn opt_bool(args: &Value, name: &str) -> Result<bool, EngineError> {
    match arg(args, name) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) if s == "true" || s == "false" => Ok(s == "true"),
        Some(other) => Err(EngineError::InvalidArgs(format!(
            "'{name}' must be a boolean, got {other}"
        ))),
    }
}

fn opt_string_map(args: &Value, name: &str) -> Result<BTreeMap<String, String>, EngineError> {
    match arg(args, name) {
        None => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => Ok(map
            .iter()
            .map(|(k, v)| {
                let text = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), text)
            })
            .collect()),
        Some(_) => Err(EngineError::InvalidArgs(format!(
            "'{name}' must be an object"
        ))),
    }
}

fn opt_strings(args: &Value, name: &str) -> Result<Vec<String>, EngineError> {
    match arg(args, name) {
        None => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str().map(String::from).ok_or_else(|| {
                    EngineError::InvalidArgs(format!("'{name}' must be a list of strings"))
                })
            })
            .collect(),
        Some(other) => Err(EngineError::InvalidArgs(format!(
            "'{name}' must be a list of strings, got {other}"
        ))),
    }
}

fn opt_usize(args: &Value, name: &str, default: usize) -> Result<usize, EngineError> {
    match arg(args, name) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                EngineError::InvalidArgs(format!("'{name}' must be a whole number, got {v}"))
            }),
    }
}

/// The longest a program may listen to a stream.
const MAX_SECONDS: usize = 300;

/// `max_seconds` and `max_events`.
fn opt_limits(args: &Value) -> Result<StreamLimits, EngineError> {
    let within = |name: &str, most: usize| {
        let given = arg(args, name)
            .map(|_| opt_usize(args, name, 0))
            .transpose()?;
        match given {
            Some(n) if n == 0 || n > most => Err(EngineError::InvalidArgs(format!(
                "'{name}' must be from 1 to {most}"
            ))),
            other => Ok(other),
        }
    };
    let seconds = within("max_seconds", MAX_SECONDS)?;
    Ok(StreamLimits {
        time: seconds
            .and_then(|s| u64::try_from(s).ok())
            .map(Duration::from_secs),
        count: within("max_events", MAX_STREAM_COUNT)?.unwrap_or(MAX_STREAM_COUNT),
        ..StreamLimits::default()
    })
}

fn opt_request(args: &Value, name: &str) -> Result<Option<Box<BruRequest>>, EngineError> {
    arg(args, name)
        .map(|v| {
            serde_json::from_value::<BruRequest>(v.clone())
                .map(Box::new)
                .map_err(|e| EngineError::InvalidArgs(format!("'{name}' is not a request: {e}")))
        })
        .transpose()
}

impl EngineCommand {
    /// The command `id` with the arguments in `args` (a JSON object; `null` for none).
    pub fn from_json(id: &str, args: &Value) -> Result<Self, EngineError> {
        if command_spec(id).is_none() {
            return Err(EngineError::UnknownCommand(id.to_string()));
        }
        let path = |name: &str| req_str(args, name).map(PathBuf::from);
        Ok(match id {
            "app.commands" => Self::ListCommands,
            "collection.open" => Self::OpenCollection {
                path: path("path")?,
            },
            "collection.create" => Self::CreateCollection {
                path: path("path")?,
                name: opt_str(args, "name")?,
            },
            "collection.reload" => Self::ReloadCollection,
            "collection.info" => Self::CollectionInfo,
            "collection.list" => Self::ListRequests,
            "collection.run" => Self::RunCollection {
                folder: opt_str(args, "folder")?.map(PathBuf::from),
                stop_on_failure: opt_bool(args, "stop_on_failure")?,
            },
            "collection.check" => Self::CheckCollection {
                folder: opt_str(args, "folder")?.map(PathBuf::from),
            },
            "folder.create" => Self::CreateFolder {
                path: path("path")?,
            },
            "env.list" => Self::ListEnvironments,
            "env.select" => Self::SelectEnvironment {
                name: opt_str(args, "name")?,
            },
            "env.get" => Self::GetEnvironment {
                name: opt_str(args, "name")?,
                reveal: opt_bool(args, "reveal")?,
            },
            "env.create" => Self::CreateEnvironment {
                name: req_str(args, "name")?,
            },
            "env.set_var" => Self::SetEnvVar {
                env: opt_str(args, "name")?,
                key: req_str(args, "key")?,
                value: req_str(args, "value")?,
                secret: opt_bool(args, "secret")?,
            },
            "env.remove_var" => Self::RemoveEnvVar {
                env: opt_str(args, "name")?,
                key: req_str(args, "key")?,
            },
            "secrets.status" => Self::SecretStatus,
            "secrets.reset" => Self::ResetSecrets,
            "oauth.login" => Self::OAuthLogin {
                relative_path: path("path")?,
            },
            "oauth.status" => Self::OAuthStatus,
            "oauth.logout" => Self::OAuthLogout {
                id: opt_str(args, "id")?,
                settings: None,
            },
            "secrets.limit" => Self::LimitSecret {
                env: opt_str(args, "name")?,
                key: req_str(args, "key")?,
                hosts: match arg(args, "hosts") {
                    // Left out by mistake, it must not remove a limit.
                    None => {
                        return Err(EngineError::InvalidArgs(String::from(
                            "missing required argument 'hosts'",
                        )));
                    }
                    Some(_) => opt_strings(args, "hosts")?,
                },
            },
            "vars.list" => Self::ListVars,
            "vars.set" => Self::SetVar {
                key: req_str(args, "key")?,
                value: req_str(args, "value")?,
            },
            "vars.clear" => Self::ClearVars,
            "cookies.list" => Self::ListCookies {
                reveal: opt_bool(args, "reveal")?,
            },
            "cookies.clear" => Self::ClearCookies {
                domain: opt_str(args, "domain")?,
                name: opt_str(args, "name")?,
            },
            "cookies.enable" => Self::EnableCookies {
                enabled: match arg(args, "enabled") {
                    None => {
                        return Err(EngineError::InvalidArgs(String::from(
                            "missing required argument 'enabled'",
                        )));
                    }
                    Some(_) => opt_bool(args, "enabled")?,
                },
            },
            "request.get" => Self::GetRequest {
                relative_path: path("path")?,
            },
            "request.create" => Self::CreateRequest {
                folder: opt_str(args, "folder")?.map(PathBuf::from),
                name: req_str(args, "name")?,
                method: opt_str(args, "method")?
                    .map(|m| {
                        HttpMethod::from_bru_block(&m.to_ascii_lowercase()).ok_or_else(|| {
                            EngineError::InvalidArgs(format!("unknown HTTP method '{m}'"))
                        })
                    })
                    .transpose()?,
                url: opt_str(args, "url")?,
            },
            "request.save" => Self::SaveRequest {
                relative_path: path("path")?,
                request: opt_request(args, "request")?.ok_or_else(|| {
                    EngineError::InvalidArgs(String::from("missing required argument 'request'"))
                })?,
            },
            "request.rename" => Self::RenameRequest {
                relative_path: path("path")?,
                name: req_str(args, "name")?,
            },
            "request.move" => Self::MoveRequest {
                relative_path: path("path")?,
                folder: path("folder")?,
            },
            "request.duplicate" => Self::DuplicateRequest {
                relative_path: path("path")?,
            },
            "request.delete" => Self::DeleteRequest {
                relative_path: path("path")?,
            },
            "request.run" => Self::RunRequest {
                relative_path: path("path")?,
                draft: opt_request(args, "request")?,
                vars: opt_string_map(args, "vars")?,
                limits: opt_limits(args)?,
            },
            "collection.import" => Self::Import {
                files: opt_strings(args, "files")?
                    .into_iter()
                    .map(PathBuf::from)
                    .collect(),
                folder: opt_str(args, "folder")?
                    .map(PathBuf::from)
                    .unwrap_or_default(),
                environment: opt_str(args, "environment")?,
                overwrite: opt_bool(args, "overwrite")?,
            },
            "collection.import_openapi" => Self::ImportOpenApi {
                file: path("file")?,
                folder: opt_str(args, "folder")?
                    .map(PathBuf::from)
                    .unwrap_or_default(),
                environment: opt_str(args, "environment")?,
                overwrite: opt_bool(args, "overwrite")?,
            },
            "request.snapshot" => Self::SnapshotRequest {
                relative_path: path("path")?,
                ignore: opt_strings(args, "ignore")?,
            },
            "request.diff" => Self::DiffRequest {
                relative_path: path("path")?,
                ignore: opt_strings(args, "ignore")?,
            },
            "collection.diff" => Self::DiffCollection {
                folder: opt_str(args, "folder")?.map(PathBuf::from),
            },
            "request.suggest_assertions" => Self::SuggestAssertions {
                relative_path: path("path")?,
                save: opt_bool(args, "save")?,
            },
            "request.vars" => Self::RequestVars {
                relative_path: path("path")?,
            },
            "request.run_file" => Self::RunFile {
                path: path("path")?,
                vars: opt_string_map(args, "vars")?,
                limits: opt_limits(args)?,
            },
            "request.curl" => Self::ExportCurl {
                relative_path: path("path")?,
                draft: opt_request(args, "request")?,
            },
            "history.list" => Self::ListHistory,
            "agent.policy" => Self::AgentPolicy,
            "agent.activity" => Self::AgentActivity {
                limit: opt_usize(args, "limit", 50)?,
            },
            "agent.compare" => Self::CompareRuns {
                id: req_str(args, "id")?,
            },
            "agent.approvals" => Self::ListApprovals,
            "agent.approve" | "agent.deny" => Self::DecideApproval {
                id: req_str(args, "id")?,
                approve: id == "agent.approve",
                reason: opt_str(args, "reason")?,
            },
            other => return Err(EngineError::UnknownCommand(other.to_string())),
        })
    }
}

impl<T: HttpTransport + 'static> EngineSession<T> {
    /// Runs command `id` with JSON `args` and returns its output as JSON.
    ///
    /// In agent mode the output (and any error) is redacted of secret values, and the command is
    /// appended to the activity log.
    pub fn dispatch_json(&mut self, id: &str, args: &Value) -> Result<Value, EngineError> {
        self.json_command(id, args, true)
    }

    /// Like [`Self::dispatch_json`], without an activity-log entry: for what a surface reads
    /// on its own to describe the collection (the MCP tool list), not what an agent asked for.
    pub fn query_json(&mut self, id: &str, args: &Value) -> Result<Value, EngineError> {
        self.json_command(id, args, false)
    }

    fn json_command(&mut self, id: &str, args: &Value, log: bool) -> Result<Value, EngineError> {
        self.finished.clear();
        let result = EngineCommand::from_json(id, args)
            .and_then(|command| self.dispatch(command))
            .and_then(|mut output| {
                // A body that is a single JSON value is only recognised as one here.
                if self.is_agent_mode()
                    && let CommandOutput::Response(report) = &mut output
                    && let Some(response) = &mut report.response
                {
                    self.redactor().clean_response(response);
                }
                serde_json::to_value(&output).map_err(|e| EngineError::Other(e.to_string()))
            });
        let Some(mode) = self.agent.clone() else {
            return result;
        };
        let finished = std::mem::take(&mut self.finished);
        let secrets = self.redactor();
        let result = match result {
            Ok(mut value) => {
                secrets.clean_output(&mut value);
                Ok(value)
            }
            Err(e) => Err(EngineError::Other(secrets.clean(&e.to_string()))),
        };
        if !log {
            return result;
        }
        let known = self.secret_values();
        let mask = LogMask::new(secrets, &known);
        let collection = self.active_collection();
        let entry = ActivityEntry {
            at: crate::agent::now_secs(),
            agent: mode.name.clone(),
            collection: collection.map(|c| c.name.clone()),
            environment: self.active_environment_name().map(String::from),
            command: id.to_string(),
            ok: result.is_ok(),
            detail: match &result {
                Ok(value) => summary(value),
                Err(e) => e.to_string(),
            },
            ..ActivityEntry::default()
        };
        let root = collection.map(|c| c.root.clone()).unwrap_or_default();
        mode.dir.record(entry, args, finished, &root, &mask);
        result
    }
}

/// One line about a command's output for the activity log.
fn summary(value: &Value) -> String {
    let kind = value.get("kind").and_then(Value::as_str).unwrap_or("done");
    match kind {
        "response" => {
            let sent = value.get("sent");
            let method = sent
                .and_then(|s| s.get("method"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let url = sent
                .and_then(|s| s.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let outcome = value
                .get("response")
                .and_then(|r| r.get("status"))
                .and_then(Value::as_u64)
                .map(|s| s.to_string())
                .or_else(|| value.get("error").and_then(Value::as_str).map(String::from))
                .unwrap_or_default();
            format!("{method} {url} → {outcome}")
        }
        "collection_run" => format!(
            "{} passed, {} failed",
            value.get("passed").and_then(Value::as_u64).unwrap_or(0),
            value.get("failed").and_then(Value::as_u64).unwrap_or(0)
        ),
        other => other.replace('_', " "),
    }
}
