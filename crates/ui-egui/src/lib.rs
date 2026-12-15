use std::path::PathBuf;

use apicraft_engine::{CommandOutput, EngineCommand, EngineError, EngineSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestEditorTab {
    #[default]
    Params,
    Headers,
    Auth,
    Body,
    Vars,
    Assertions,
    Scripts,
    Docs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResponseViewerTab {
    #[default]
    Body,
    Headers,
    Assertions,
    Timeline,
}

/// 3-pane workbench state (Collection Tree | Request Editor | Response Viewer)
/// ready to be driven by `eframe` + `storytold/craft-libs` (`craft-ui`, `craft-theme`).
#[derive(Debug, Default)]
pub struct WorkbenchApp {
    pub session: EngineSession,
    pub selected_request: Option<PathBuf>,
    pub request_tab: RequestEditorTab,
    pub response_tab: ResponseViewerTab,
    pub last_status_line: Option<String>,
    pub last_response_body: Option<String>,
}

impl WorkbenchApp {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_collection(&mut self, path: PathBuf) -> Result<CommandOutput, EngineError> {
        let out = self
            .session
            .dispatch(EngineCommand::OpenCollection { path })?;
        self.selected_request = None;
        Ok(out)
    }

    pub fn select_request(&mut self, relative_path: PathBuf) -> Result<CommandOutput, EngineError> {
        let out = self.session.dispatch(EngineCommand::GetRequest {
            relative_path: relative_path.clone(),
        })?;
        self.selected_request = Some(relative_path);
        Ok(out)
    }

    pub fn send_selected(&mut self) -> Result<CommandOutput, EngineError> {
        let path = self
            .selected_request
            .clone()
            .ok_or_else(|| EngineError::RequestNotFound(String::from("<none selected>")))?;
        let out = self.session.dispatch(EngineCommand::RunRequest {
            relative_path: path,
            draft: None,
        })?;
        if let CommandOutput::Response(ref report) = out
            && let Some(resp) = &report.response
        {
            self.last_status_line = Some(format!(
                "HTTP {} {} ({} ms)",
                resp.status, resp.reason, resp.duration_ms
            ));
            self.last_response_body = Some(resp.body.clone());
        }
        Ok(out)
    }
}
