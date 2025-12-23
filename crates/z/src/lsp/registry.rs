use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, AppContext as _, AsyncApp, Entity, Task, WeakEntity};
use language::{Buffer, Diagnostic, DiagnosticEntry, DiagnosticSet, PointUtf16};
use lsp::{LanguageServer, LanguageServerBinary, LanguageServerId, LanguageServerName};
use parking_lot::Mutex;

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
struct ServerKey {
    language: String,
    root: PathBuf,
}

struct ActiveServer {
    server: Arc<LanguageServer>,
    open_documents: HashMap<lsp::Uri, i32>,
    open_buffers: HashMap<lsp::Uri, WeakEntity<Buffer>>,
    sync_kind: lsp::TextDocumentSyncKind,
}

fn get_sync_kind(server: &LanguageServer) -> lsp::TextDocumentSyncKind {
    server
        .capabilities()
        .text_document_sync
        .as_ref()
        .and_then(|sync| match sync {
            lsp::TextDocumentSyncCapability::Kind(kind) => Some(*kind),
            lsp::TextDocumentSyncCapability::Options(opts) => opts.change,
        })
        .unwrap_or(lsp::TextDocumentSyncKind::FULL)
}

type ProgressCallback = Option<
    Box<dyn Fn(LanguageServerId, String, lsp::WorkDoneProgress, &mut AsyncApp) + Send + Sync>,
>;
type MessageCallback =
    Option<Box<dyn Fn(LanguageServerId, lsp::MessageType, String, &mut AsyncApp) + Send + Sync>>;

pub struct LspRegistry {
    servers: Arc<Mutex<HashMap<ServerKey, ActiveServer>>>,
    next_server_id: Arc<Mutex<usize>>,
    progress_callback: Arc<Mutex<ProgressCallback>>,
    message_callback: Arc<Mutex<MessageCallback>>,
}

impl Default for LspRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for LspRegistry {
    fn clone(&self) -> Self {
        Self {
            servers: self.servers.clone(),
            next_server_id: self.next_server_id.clone(),
            progress_callback: self.progress_callback.clone(),
            message_callback: self.message_callback.clone(),
        }
    }
}

impl LspRegistry {
    pub fn new() -> Self {
        Self {
            servers: Arc::new(Mutex::new(HashMap::new())),
            next_server_id: Arc::new(Mutex::new(0)),
            progress_callback: Arc::new(Mutex::new(None)),
            message_callback: Arc::new(Mutex::new(None)),
        }
    }

    fn next_server_id(&self) -> LanguageServerId {
        let mut id = self.next_server_id.lock();
        let current = *id;
        *id += 1;
        LanguageServerId(current)
    }

    pub fn set_progress_callback(&self, callback: ProgressCallback) {
        *self.progress_callback.lock() = callback;
    }

    pub fn set_message_callback(&self, callback: MessageCallback) {
        *self.message_callback.lock() = callback;
    }

    pub fn get_or_start_server(
        &self,
        file_path: &Path,
        language_id: &str,
        cx: &mut App,
    ) -> Task<Result<Option<Arc<LanguageServer>>>> {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root.clone(),
        };

        {
            let servers = self.servers.lock();
            if let Some(active) = servers.get(&key) {
                return Task::ready(Ok(Some(active.server.clone())));
            }
        }

        let binary = match language_binary(language_id) {
            Some(b) => b,
            None => return Task::ready(Ok(None)),
        };

        let server_id = self.next_server_id();
        let server_name = LanguageServerName::new_static(match language_id {
            "rust" => "rust-analyzer",
            "typescript" | "typescriptreact" | "javascript" | "javascriptreact" => {
                "typescript-language-server"
            }
            "python" => "pyright",
            "go" => "gopls",
            _ => "unknown",
        });

        let stderr_capture = Arc::new(Mutex::new(None));
        let servers = self.servers.clone();
        let progress_callback = self.progress_callback.clone();
        let message_callback = self.message_callback.clone();

        cx.spawn(async move |cx| {
            let server = LanguageServer::new(
                stderr_capture,
                server_id,
                server_name,
                binary,
                &workspace_root,
                None,
                None,
                cx,
            )?;

            let init_params = cx.update(|cx| server.default_initialize_params(false, cx))?;
            let configuration = Arc::new(lsp::DidChangeConfigurationParams {
                settings: serde_json::Value::Null,
            });

            let initialized = cx
                .update(|cx| server.initialize(init_params, configuration, cx))?
                .await?;

            let server_id = initialized.server_id();
            let sync_kind = get_sync_kind(&initialized);

            {
                let mut servers_lock = servers.lock();
                servers_lock.insert(
                    key,
                    ActiveServer {
                        server: initialized.clone(),
                        open_documents: HashMap::new(),
                        open_buffers: HashMap::new(),
                        sync_kind,
                    },
                );
            }

            initialized
                .on_request::<lsp::request::WorkDoneProgressCreate, _, _>({
                    move |_params, _cx| async move { Ok(()) }
                })
                .detach();

            initialized
                .on_notification::<lsp::notification::Progress, _>({
                    let server_id = initialized.server_id();
                    let progress_callback = progress_callback.clone();
                    move |params, cx| {
                        let lsp::ProgressParamsValue::WorkDone(progress) = params.value else {
                            return;
                        };

                        let token = match &params.token {
                            lsp::NumberOrString::String(s) => s.clone(),
                            lsp::NumberOrString::Number(n) => n.to_string(),
                        };

                        if std::env::var_os("Z_DEBUG_LSP_PROGRESS").is_some() {
                            match &progress {
                                lsp::WorkDoneProgress::Begin(report) => {
                                    eprintln!(
                                        "[lsp] {server_id:?} [{token}] begin: {}{}",
                                        report.title,
                                        report
                                            .message
                                            .as_ref()
                                            .map(|m| format!(" - {m}"))
                                            .unwrap_or_default()
                                    );
                                }
                                lsp::WorkDoneProgress::Report(report) => {
                                    eprintln!(
                                        "[lsp] {server_id:?} [{token}] report: {}{}",
                                        report.message.as_deref().unwrap_or("progress"),
                                        report
                                            .percentage
                                            .map(|p| format!(" ({p}%)"))
                                            .unwrap_or_default()
                                    );
                                }
                                lsp::WorkDoneProgress::End(report) => {
                                    eprintln!(
                                        "[lsp] {server_id:?} [{token}] end{}",
                                        report
                                            .message
                                            .as_ref()
                                            .map(|m| format!(": {m}"))
                                            .unwrap_or_default()
                                    );
                                }
                            }
                        }

                        if let Some(callback) = progress_callback.lock().as_ref() {
                            callback(server_id, token, progress, cx);
                        }
                    }
                })
                .detach();

            initialized
                .on_notification::<lsp::notification::PublishDiagnostics, _>({
                    let servers = servers.clone();
                    move |params, cx| {
                        apply_diagnostics_to_buffer(&servers, server_id, params, cx);
                    }
                })
                .detach();

            initialized
                .on_notification::<lsp::notification::ShowMessage, _>({
                    let server_id = initialized.server_id();
                    let message_callback = message_callback.clone();
                    move |params, cx| {
                        if std::env::var_os("Z_DEBUG_LSP_MESSAGE").is_some() {
                            eprintln!(
                                "[lsp] {server_id:?} message ({:?}): {}",
                                params.typ, params.message
                            );
                        }

                        if let Some(callback) = message_callback.lock().as_ref() {
                            callback(server_id, params.typ, params.message, cx);
                        }
                    }
                })
                .detach();

            initialized
                .on_notification::<lsp::notification::LogMessage, _>({
                    let server_id = initialized.server_id();
                    let message_callback = message_callback.clone();
                    move |params, cx| {
                        if std::env::var_os("Z_DEBUG_LSP_MESSAGE").is_some() {
                            eprintln!(
                                "[lsp] {server_id:?} log ({:?}): {}",
                                params.typ, params.message
                            );
                        }

                        if let Some(callback) = message_callback.lock().as_ref() {
                            callback(server_id, params.typ, params.message, cx);
                        }
                    }
                })
                .detach();

            Ok(Some(initialized))
        })
    }

    pub fn get_server(&self, file_path: &Path, language_id: &str) -> Option<Arc<LanguageServer>> {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root,
        };

        let servers = self.servers.lock();
        servers.get(&key).map(|a| a.server.clone())
    }

    pub fn did_open(
        &self,
        file_path: &Path,
        language_id: &str,
        buffer: &Entity<Buffer>,
        cx: &App,
    ) {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root,
        };

        let Ok(uri) = lsp::Uri::from_file_path(file_path) else {
            return;
        };

        let mut servers = self.servers.lock();
        if let Some(active) = servers.get_mut(&key) {
            let version = active.open_documents.get(&uri).copied().unwrap_or(0) + 1;
            active.open_documents.insert(uri.clone(), version);
            active.open_buffers.insert(uri.clone(), buffer.downgrade());

            let text = buffer.read(cx).text();
            active
                .server
                .register_buffer(uri, language_id.to_string(), version, text);
        }
    }

    pub fn did_change(
        &self,
        file_path: &Path,
        language_id: &str,
        buffer: &Entity<Buffer>,
        cx: &App,
    ) {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root,
        };

        let Ok(uri) = lsp::Uri::from_file_path(file_path) else {
            return;
        };

        let mut servers = self.servers.lock();
        if let Some(active) = servers.get_mut(&key) {
            if active.sync_kind == lsp::TextDocumentSyncKind::NONE {
                return;
            }

            let version = active.open_documents.get(&uri).copied().unwrap_or(0) + 1;
            active.open_documents.insert(uri.clone(), version);

            let text = buffer.read(cx).text();

            active
                .server
                .notify::<lsp::notification::DidChangeTextDocument>(
                    lsp::DidChangeTextDocumentParams {
                        text_document: lsp::VersionedTextDocumentIdentifier {
                            uri,
                            version,
                        },
                        content_changes: vec![lsp::TextDocumentContentChangeEvent {
                            range: None,
                            range_length: None,
                            text,
                        }],
                    },
                )
                .ok();
        }
    }

    pub fn did_close(&self, file_path: &Path, language_id: &str) {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root,
        };

        let Ok(uri) = lsp::Uri::from_file_path(file_path) else {
            return;
        };

        let mut servers = self.servers.lock();
        if let Some(active) = servers.get_mut(&key) {
            active.open_documents.remove(&uri);
            active.open_buffers.remove(&uri);
            active.server.unregister_buffer(uri);
        }
    }

    pub fn did_save(&self, file_path: &Path, language_id: &str) {
        let workspace_root = find_workspace_root(file_path);
        let key = ServerKey {
            language: language_id.to_string(),
            root: workspace_root,
        };

        let Ok(uri) = lsp::Uri::from_file_path(file_path) else {
            return;
        };

        let servers = self.servers.lock();
        if let Some(active) = servers.get(&key) {
            active
                .server
                .notify::<lsp::notification::DidSaveTextDocument>(lsp::DidSaveTextDocumentParams {
                    text_document: lsp::TextDocumentIdentifier { uri },
                    text: None,
                })
                .ok();
        }
    }

    #[allow(dead_code)]
    pub fn shutdown_all(&self) {
        let mut servers = self.servers.lock();
        servers.clear();
    }

    #[allow(deprecated)]
    pub fn workspace_symbols(
        &self,
        query: &str,
        file_path: &Path,
        language_id: &str,
        cx: &App,
    ) -> Task<Result<Vec<lsp::SymbolInformation>>> {
        let server = self.get_server(file_path, language_id).filter(|server| {
            server
                .capabilities()
                .workspace_symbol_provider
                .is_some()
        });

        let Some(server) = server else {
            return Task::ready(Ok(vec![]));
        };

        let query = query.to_string();
        cx.background_spawn(async move {
            let params = lsp::WorkspaceSymbolParams {
                query,
                ..Default::default()
            };

            let response = server
                .request::<lsp::request::WorkspaceSymbolRequest>(params)
                .await
                .into_response()?;

            let symbols = match response {
                Some(lsp::WorkspaceSymbolResponse::Flat(symbols)) => symbols,
                Some(lsp::WorkspaceSymbolResponse::Nested(symbols)) => symbols
                    .into_iter()
                    .filter_map(|s| match s {
                        lsp::WorkspaceSymbol {
                            name,
                            kind,
                            location: lsp::OneOf::Left(location),
                            ..
                        } => Some(lsp::SymbolInformation {
                            name,
                            kind,
                            location,
                            deprecated: None,
                            tags: None,
                            container_name: None,
                        }),
                        _ => None,
                    })
                    .collect(),
                None => vec![],
            };

            Ok(symbols)
        })
    }

}

fn apply_diagnostics_to_buffer<C: gpui::AppContext>(
    servers: &Arc<Mutex<HashMap<ServerKey, ActiveServer>>>,
    server_id: LanguageServerId,
    params: lsp::PublishDiagnosticsParams,
    cx: &mut C,
) {
    let servers = servers.lock();
    for active in servers.values() {
        if let Some(buffer) = active.open_buffers.get(&params.uri).and_then(|w| w.upgrade()) {
            buffer.update(cx, |buffer, cx| {
                let mut group_id = 0;
                let entries: Vec<DiagnosticEntry<PointUtf16>> = params
                    .diagnostics
                    .iter()
                    .map(|d| {
                        let current_group_id = group_id;
                        group_id += 1;

                        let start = buffer.clip_point_utf16(
                            language::point_from_lsp(d.range.start),
                            text::Bias::Left,
                        );
                        let end = buffer.clip_point_utf16(
                            language::point_from_lsp(d.range.end),
                            text::Bias::Right,
                        );

                        DiagnosticEntry {
                            range: start..end,
                            diagnostic: Diagnostic {
                                source: d.source.clone(),
                                code: d.code.clone(),
                                severity: d.severity.unwrap_or(lsp::DiagnosticSeverity::ERROR),
                                message: d.message.clone(),
                                group_id: current_group_id,
                                is_primary: true,
                                ..Default::default()
                            },
                        }
                    })
                    .collect();

                let diagnostic_set = DiagnosticSet::new(entries, buffer);
                buffer.update_diagnostics(server_id, diagnostic_set, cx);
            });
            break;
        }
    }
}

pub fn find_workspace_root(file_path: &Path) -> PathBuf {
    let markers = &[
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        ".git",
    ];

    let mut current = file_path.parent();
    while let Some(dir) = current {
        for marker in markers {
            if dir.join(marker).exists() {
                return dir.to_path_buf();
            }
        }
        current = dir.parent();
    }

    file_path.parent().unwrap_or(Path::new("/")).to_path_buf()
}

fn language_binary(language_id: &str) -> Option<LanguageServerBinary> {
    match language_id {
        "rust" => Some(LanguageServerBinary {
            path: PathBuf::from("rust-analyzer"),
            arguments: vec![],
            env: None,
        }),
        "typescript" | "typescriptreact" | "javascript" | "javascriptreact" => {
            Some(LanguageServerBinary {
                path: PathBuf::from("typescript-language-server"),
                arguments: vec![OsString::from("--stdio")],
                env: None,
            })
        }
        "python" => Some(LanguageServerBinary {
            path: PathBuf::from("pyright-langserver"),
            arguments: vec![OsString::from("--stdio")],
            env: None,
        }),
        "go" => Some(LanguageServerBinary {
            path: PathBuf::from("gopls"),
            arguments: vec![],
            env: None,
        }),
        _ => None,
    }
}

pub fn detect_language_id(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| match ext {
            "rs" => "rust",
            "ts" => "typescript",
            "tsx" => "typescriptreact",
            "js" => "javascript",
            "jsx" => "javascriptreact",
            "py" => "python",
            "go" => "go",
            "c" | "h" => "c",
            "cpp" | "cc" | "cxx" | "hpp" => "cpp",
            _ => "plaintext",
        })
        .unwrap_or("plaintext")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_workspace_root_detection_cargo() {
        let temp_dir = std::env::temp_dir().join("test_workspace_cargo");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();
        fs::write(temp_dir.join("Cargo.toml"), "[package]").unwrap();
        fs::create_dir_all(temp_dir.join("src")).unwrap();

        let file_path = temp_dir.join("src/main.rs");
        let root = find_workspace_root(&file_path);
        assert_eq!(root, temp_dir);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_workspace_root_detection_package_json() {
        let temp_dir = std::env::temp_dir().join("test_workspace_npm");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();
        fs::write(temp_dir.join("package.json"), "{}").unwrap();
        fs::create_dir_all(temp_dir.join("src")).unwrap();

        let file_path = temp_dir.join("src/index.ts");
        let root = find_workspace_root(&file_path);
        assert_eq!(root, temp_dir);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_workspace_root_fallback() {
        let file_path = PathBuf::from("/nonexistent/path/to/file.rs");
        let root = find_workspace_root(&file_path);
        assert_eq!(root, PathBuf::from("/nonexistent/path/to"));
    }

    #[test]
    fn test_detect_language_id() {
        assert_eq!(detect_language_id(Path::new("foo.rs")), "rust");
        assert_eq!(detect_language_id(Path::new("foo.ts")), "typescript");
        assert_eq!(detect_language_id(Path::new("foo.tsx")), "typescriptreact");
        assert_eq!(detect_language_id(Path::new("foo.py")), "python");
        assert_eq!(detect_language_id(Path::new("foo.go")), "go");
        assert_eq!(detect_language_id(Path::new("foo.unknown")), "plaintext");
        assert_eq!(detect_language_id(Path::new("no_extension")), "plaintext");
    }
}
