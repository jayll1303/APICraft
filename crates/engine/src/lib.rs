use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use apicraft_core::{BruRequest, Collection, CollectionError, load_collection, parse_bru_request};
use apicraft_http::{HttpError, HttpResponse, HttpTransport, StdHttpTransport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: &'static str,
    pub description: &'static str,
}

/// Canonical command catalog shared across GUI, CLI, and MCP surfaces.
pub const COMMAND_CATALOG: &[CommandSpec] = &[
    CommandSpec {
        id: "collection.open",
        description: "Open a local Bruno-compatible collection directory",
    },
    CommandSpec {
        id: "collection.list",
        description: "List requests in the active collection",
    },
    CommandSpec {
        id: "env.list",
        description: "List environments in the active collection",
    },
    CommandSpec {
        id: "env.select",
        description: "Select the active environment by name",
    },
    CommandSpec {
        id: "request.get",
        description: "Inspect a parsed .bru request by relative path",
    },
    CommandSpec {
        id: "request.run",
        description: "Execute a .bru request using active environment variables",
    },
];

#[derive(Debug)]
pub enum EngineError {
    NoCollectionOpen,
    EnvironmentNotFound(String),
    RequestNotFound(String),
    Collection(CollectionError),
    Http(HttpError),
    Io(std::io::Error),
    Parse(apicraft_core::BruParseError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCollectionOpen => f.write_str("no collection is currently open"),
            Self::EnvironmentNotFound(name) => write!(f, "environment not found: '{name}'"),
            Self::RequestNotFound(path) => write!(f, "request not found: '{path}'"),
            Self::Collection(e) => write!(f, "{e}"),
            Self::Http(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EngineError {}

#[derive(Debug, Clone)]
pub enum EngineCommand {
    OpenCollection {
        path: PathBuf,
    },
    ListRequests,
    ListEnvironments,
    SelectEnvironment {
        name: Option<String>,
    },
    GetRequest {
        relative_path: PathBuf,
    },
    RunRequest {
        relative_path: PathBuf,
    },
    RunFile {
        path: PathBuf,
        vars: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone)]
pub enum CommandOutput {
    CollectionOpened {
        name: String,
        request_count: usize,
        environment_count: usize,
    },
    RequestList(Vec<(PathBuf, String, String)>),
    EnvironmentList(Vec<String>),
    EnvironmentSelected(Option<String>),
    RequestDetails(Box<BruRequest>),
    Response(HttpResponse),
}

#[derive(Debug)]
pub struct EngineSession<T: HttpTransport = StdHttpTransport> {
    collection: Option<Collection>,
    active_env: Option<String>,
    transport: T,
}

impl Default for EngineSession<StdHttpTransport> {
    fn default() -> Self {
        Self::new(StdHttpTransport::default())
    }
}

impl<T: HttpTransport> EngineSession<T> {
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self {
            collection: None,
            active_env: None,
            transport,
        }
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
    pub fn active_vars(&self) -> BTreeMap<String, String> {
        let Some(collection) = &self.collection else {
            return BTreeMap::new();
        };
        let Some(env_name) = &self.active_env else {
            return BTreeMap::new();
        };
        collection
            .environments
            .iter()
            .find(|e| &e.name == env_name)
            .map_or_else(BTreeMap::new, apicraft_core::BruEnvironment::to_enabled_map)
    }

    pub fn dispatch(&mut self, command: EngineCommand) -> Result<CommandOutput, EngineError> {
        match command {
            EngineCommand::OpenCollection { path } => {
                let col = load_collection(&path).map_err(EngineError::Collection)?;
                let output = CommandOutput::CollectionOpened {
                    name: col.name.clone(),
                    request_count: col.items.len(),
                    environment_count: col.environments.len(),
                };
                self.active_env = col.environments.first().map(|e| e.name.clone());
                self.collection = Some(col);
                Ok(output)
            }
            EngineCommand::ListRequests => {
                let col = self
                    .collection
                    .as_ref()
                    .ok_or(EngineError::NoCollectionOpen)?;
                let list = col
                    .items
                    .iter()
                    .map(|item| {
                        (
                            item.relative_path.clone(),
                            item.request.method.as_http_verb().to_string(),
                            item.request.meta.name.clone(),
                        )
                    })
                    .collect();
                Ok(CommandOutput::RequestList(list))
            }
            EngineCommand::ListEnvironments => {
                let col = self
                    .collection
                    .as_ref()
                    .ok_or(EngineError::NoCollectionOpen)?;
                let names = col.environments.iter().map(|e| e.name.clone()).collect();
                Ok(CommandOutput::EnvironmentList(names))
            }
            EngineCommand::SelectEnvironment { name } => {
                let col = self
                    .collection
                    .as_ref()
                    .ok_or(EngineError::NoCollectionOpen)?;
                if let Some(ref target) = name
                    && !col.environments.iter().any(|e| &e.name == target)
                {
                    return Err(EngineError::EnvironmentNotFound(target.clone()));
                }
                self.active_env = name.clone();
                Ok(CommandOutput::EnvironmentSelected(name))
            }
            EngineCommand::GetRequest { relative_path } => {
                let col = self
                    .collection
                    .as_ref()
                    .ok_or(EngineError::NoCollectionOpen)?;
                let item = col
                    .items
                    .iter()
                    .find(|i| i.relative_path == relative_path)
                    .ok_or_else(|| {
                        EngineError::RequestNotFound(relative_path.display().to_string())
                    })?;
                Ok(CommandOutput::RequestDetails(Box::new(
                    item.request.clone(),
                )))
            }
            EngineCommand::RunRequest { relative_path } => {
                let col = self
                    .collection
                    .as_ref()
                    .ok_or(EngineError::NoCollectionOpen)?;
                let item = col
                    .items
                    .iter()
                    .find(|i| i.relative_path == relative_path)
                    .ok_or_else(|| {
                        EngineError::RequestNotFound(relative_path.display().to_string())
                    })?;
                let vars = self.active_vars();
                let resp = self
                    .transport
                    .execute(&item.request, &vars)
                    .map_err(EngineError::Http)?;
                Ok(CommandOutput::Response(resp))
            }
            EngineCommand::RunFile { path, vars } => {
                let resp = run_standalone_file(&self.transport, &path, &vars)?;
                Ok(CommandOutput::Response(resp))
            }
        }
    }
}

fn run_standalone_file<T: HttpTransport>(
    transport: &T,
    path: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<HttpResponse, EngineError> {
    let raw = std::fs::read_to_string(path).map_err(EngineError::Io)?;
    let req = parse_bru_request(&raw).map_err(EngineError::Parse)?;
    transport.execute(&req, vars).map_err(EngineError::Http)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn executes_bru_request_against_local_http_server() -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();

        let server = thread::spawn(move || -> std::io::Result<()> {
            let (mut socket, _) = listener.accept()?;
            let mut buf = [0_u8; 1024];
            let _ = socket.read(&mut buf)?;
            let body = r#"{"ok":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes())?;
            Ok(())
        });

        let tmp = std::env::temp_dir().join(format!("apicraft_test_{port}"));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("environments"))?;
        std::fs::write(tmp.join("bruno.json"), r#"{"name": "Test Suite"}"#)?;
        std::fs::write(
            tmp.join("environments/local.bru"),
            format!("vars {{\n  baseUrl: http://127.0.0.1:{port}\n}}\n"),
        )?;
        std::fs::write(
            tmp.join("health.bru"),
            "meta {\n  name: Health\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{baseUrl}}/health\n  body: none\n  auth: none\n}\n\nassert {\n  res.status: eq 200\n  res.body: contains \"ok\":true\n}\n",
        )?;

        let mut session = EngineSession::default();
        let opened = session.dispatch(EngineCommand::OpenCollection { path: tmp.clone() })?;
        assert!(matches!(
            opened,
            CommandOutput::CollectionOpened {
                request_count: 1,
                environment_count: 1,
                ..
            }
        ));

        let output = session.dispatch(EngineCommand::RunRequest {
            relative_path: PathBuf::from("health.bru"),
        })?;
        match output {
            CommandOutput::Response(resp) => {
                assert_eq!(resp.status, 200);
                assert_eq!(resp.body, r#"{"ok":true}"#);
                assert_eq!(resp.assertions.len(), 2);
                assert!(resp.assertions.iter().all(|a| a.passed));
            }
            _ => return Err("expected response output".into()),
        }

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }
}
