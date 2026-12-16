//! The JSON control channel: a command id plus a JSON object of arguments in, JSON out. The CLI's
//! `exec` and the MCP server both speak it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use apicraft_core::{BruRequest, HttpMethod};
use apicraft_http::HttpTransport;
use serde_json::Value;

use crate::{EngineCommand, EngineError, EngineSession, command_spec};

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
            "vars.list" => Self::ListVars,
            "vars.set" => Self::SetVar {
                key: req_str(args, "key")?,
                value: req_str(args, "value")?,
            },
            "vars.clear" => Self::ClearVars,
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
            },
            "request.run_file" => Self::RunFile {
                path: path("path")?,
                vars: match arg(args, "vars") {
                    None => BTreeMap::new(),
                    Some(Value::Object(map)) => map
                        .iter()
                        .map(|(k, v)| {
                            let text = match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            };
                            (k.clone(), text)
                        })
                        .collect(),
                    Some(_) => {
                        return Err(EngineError::InvalidArgs(String::from(
                            "'vars' must be an object",
                        )));
                    }
                },
            },
            "request.curl" => Self::ExportCurl {
                relative_path: path("path")?,
                draft: opt_request(args, "request")?,
            },
            "history.list" => Self::ListHistory,
            other => return Err(EngineError::UnknownCommand(other.to_string())),
        })
    }
}

impl<T: HttpTransport + 'static> EngineSession<T> {
    /// Runs command `id` with JSON `args` and returns its output as JSON.
    pub fn dispatch_json(&mut self, id: &str, args: &Value) -> Result<Value, EngineError> {
        let command = EngineCommand::from_json(id, args)?;
        let output = self.dispatch(command)?;
        serde_json::to_value(&output).map_err(|e| EngineError::Other(e.to_string()))
    }
}
