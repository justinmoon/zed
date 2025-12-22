use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gpui::{App, Entity, Task};
use language::Buffer;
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
}

pub struct LspRegistry {
    servers: Arc<Mutex<HashMap<ServerKey, ActiveServer>>>,
    next_server_id: Arc<Mutex<usize>>,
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
        }
    }
}

impl LspRegistry {
    pub fn new() -> Self {
        Self {
            servers: Arc::new(Mutex::new(HashMap::new())),
            next_server_id: Arc::new(Mutex::new(0)),
        }
    }

    fn next_server_id(&self) -> LanguageServerId {
        let mut id = self.next_server_id.lock();
        let current = *id;
        *id += 1;
        LanguageServerId(current)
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

            {
                let mut servers_lock = servers.lock();
                servers_lock.insert(
                    key,
                    ActiveServer {
                        server: initialized.clone(),
                        open_documents: HashMap::new(),
                    },
                );
            }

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

            let text = buffer.read(cx).text();
            active.server.register_buffer(uri, language_id.to_string(), version, text);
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
