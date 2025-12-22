use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use futures::channel::mpsc;
use gpui::{App, BackgroundExecutor, Task};
use parking_lot::Mutex;

use super::types::*;
use super::LspClient;

pub struct DirectLspClient {
    #[allow(dead_code)]
    working_dir: PathBuf,
    #[allow(dead_code)]
    executor: BackgroundExecutor,
    file_versions: Mutex<HashMap<PathBuf, i32>>,
    diagnostic_subscribers:
        Mutex<HashMap<PathBuf, Vec<mpsc::UnboundedSender<Vec<LspDiagnostic>>>>>,
}

impl DirectLspClient {
    pub fn new(working_dir: &Path, cx: &App) -> Self {
        let executor = cx.background_executor().clone();
        Self {
            working_dir: working_dir.to_path_buf(),
            executor,
            file_versions: Mutex::new(HashMap::new()),
            diagnostic_subscribers: Mutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)]
    fn language_id_for_path(&self, path: &Path) -> Option<String> {
        let ext = path.extension()?.to_str()?;
        match ext {
            "rs" => Some("rust".to_string()),
            "ts" => Some("typescript".to_string()),
            "tsx" => Some("typescriptreact".to_string()),
            "js" => Some("javascript".to_string()),
            "jsx" => Some("javascriptreact".to_string()),
            "py" => Some("python".to_string()),
            "go" => Some("go".to_string()),
            "c" | "h" => Some("c".to_string()),
            "cpp" | "cc" | "cxx" | "hpp" => Some("cpp".to_string()),
            _ => None,
        }
    }
}

impl LspClient for DirectLspClient {
    fn completions(
        &self,
        _file_path: &Path,
        _position: LspPosition,
        _trigger: Option<CompletionTrigger>,
    ) -> Task<Result<Vec<LspCompletion>>> {
        Task::ready(Ok(vec![]))
    }

    fn hover(&self, _file_path: &Path, _position: LspPosition) -> Task<Result<Option<LspHover>>> {
        Task::ready(Ok(None))
    }

    fn goto_definition(
        &self,
        _file_path: &Path,
        _position: LspPosition,
    ) -> Task<Result<Vec<LspLocation>>> {
        Task::ready(Ok(vec![]))
    }

    fn references(
        &self,
        _file_path: &Path,
        _position: LspPosition,
        _include_declaration: bool,
    ) -> Task<Result<Vec<LspLocation>>> {
        Task::ready(Ok(vec![]))
    }

    fn document_highlights(
        &self,
        _file_path: &Path,
        _position: LspPosition,
    ) -> Task<Result<Vec<LspDocumentHighlight>>> {
        Task::ready(Ok(vec![]))
    }

    fn prepare_rename(
        &self,
        _file_path: &Path,
        _position: LspPosition,
    ) -> Task<Result<Option<LspRange>>> {
        Task::ready(Ok(None))
    }

    fn rename(
        &self,
        _file_path: &Path,
        _position: LspPosition,
        _new_name: String,
    ) -> Task<Result<LspWorkspaceEdit>> {
        Task::ready(Ok(LspWorkspaceEdit::default()))
    }

    fn inlay_hints(&self, _file_path: &Path, _range: LspRange) -> Task<Result<Vec<LspInlayHint>>> {
        Task::ready(Ok(vec![]))
    }

    fn subscribe_diagnostics(
        &self,
        file_path: &Path,
    ) -> mpsc::UnboundedReceiver<Vec<LspDiagnostic>> {
        let (tx, rx) = mpsc::unbounded();
        let mut subscribers = self.diagnostic_subscribers.lock();
        subscribers
            .entry(file_path.to_path_buf())
            .or_default()
            .push(tx);
        rx
    }

    fn did_open(&self, file_path: &Path, _content: &str, _language_id: &str) {
        self.file_versions
            .lock()
            .insert(file_path.to_path_buf(), 1);
        log::info!("LSP: did_open {}", file_path.display());
    }

    fn did_change(&self, file_path: &Path, _content: &str, _version: i32) {
        let mut versions = self.file_versions.lock();
        let v = versions.entry(file_path.to_path_buf()).or_insert(0);
        *v += 1;
        log::debug!("LSP: did_change {} (v{})", file_path.display(), *v);
    }

    fn did_save(&self, file_path: &Path) {
        log::info!("LSP: did_save {}", file_path.display());
    }

    fn did_close(&self, file_path: &Path) {
        self.diagnostic_subscribers.lock().remove(file_path);
        self.file_versions.lock().remove(file_path);
        log::info!("LSP: did_close {}", file_path.display());
    }
}
