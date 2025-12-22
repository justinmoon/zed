mod adapter;
mod direct;
mod process;
mod types;

pub use adapter::LspClientAdapter;
pub use direct::DirectLspClient;
pub use types::*;

use anyhow::Result;
use futures::channel::mpsc;
use gpui::Task;
use std::path::Path;

pub trait LspClient: Send + Sync + 'static {
    fn completions(
        &self,
        file_path: &Path,
        position: LspPosition,
        trigger: Option<CompletionTrigger>,
    ) -> Task<Result<Vec<LspCompletion>>>;

    fn hover(&self, file_path: &Path, position: LspPosition) -> Task<Result<Option<LspHover>>>;

    fn goto_definition(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Vec<LspLocation>>>;

    fn references(
        &self,
        file_path: &Path,
        position: LspPosition,
        include_declaration: bool,
    ) -> Task<Result<Vec<LspLocation>>>;

    fn document_highlights(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Vec<LspDocumentHighlight>>>;

    fn prepare_rename(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Option<LspRange>>>;

    fn rename(
        &self,
        file_path: &Path,
        position: LspPosition,
        new_name: String,
    ) -> Task<Result<LspWorkspaceEdit>>;

    fn inlay_hints(&self, file_path: &Path, range: LspRange) -> Task<Result<Vec<LspInlayHint>>>;

    fn subscribe_diagnostics(
        &self,
        file_path: &Path,
    ) -> mpsc::UnboundedReceiver<Vec<LspDiagnostic>>;

    fn did_open(&self, file_path: &Path, content: &str, language_id: &str);

    fn did_change(&self, file_path: &Path, content: &str, version: i32);

    fn did_save(&self, file_path: &Path);

    fn did_close(&self, file_path: &Path);
}
