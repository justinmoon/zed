# LSP Implementation Plan for z

## Overview

This document describes how to add LSP (Language Server Protocol) support to the `z` standalone editor. The architecture is designed to work standalone today while being compatible with future Stoa integration.

## Context

### What is z?

`z` is a minimal standalone editor built on Zed's `editor::Editor` widget. It lives at `~/code/zed/crates/z/` within the Zed workspace. Current features:
- Single-file editing with Zed's full editor capabilities
- Syntax highlighting via native tree-sitter grammars
- Vim mode with full keybindings
- File save/open

### What is Stoa?

Stoa (`~/code/stoa/`) is a tiling window manager that will eventually host z as embedded panes. Key architectural principle: **Stoa owns shared services, apps are lean consumers.**

When z runs inside Stoa, LSP servers will be managed centrally by Stoa's registry, shared across all editor panes. But z needs to work standalone first.

### The WASM Crash Fix

The `language` crate was crashing on M4 Macs due to wasmtime/cranelift JIT compilation. This was fixed by adding a `wasm-grammars` feature flag:
- `crates/language/Cargo.toml` - Added `wasm-grammars = []` feature
- `crates/language/src/language.rs` - Wrapped WASM engine init in `#[cfg(feature = "wasm-grammars")]`
- z doesn't enable this feature, so no WASM, no crash
- Native tree-sitter grammars still work perfectly

## Architecture

### Target Design

```
┌─────────────────────────────────────────────────────────────┐
│                     LspClient trait                         │
│  (stable interface - defined in z crate)                    │
└─────────────────────────────────────────────────────────────┘
                    ▲                    ▲
                    │                    │
         ┌─────────┴──────┐    ┌────────┴─────────┐
         │ DirectLspClient │    │ StoaLspClient    │
         │ (standalone)    │    │ (future)         │
         │                 │    │                  │
         │ Spawns servers  │    │ Connects to      │
         │ directly        │    │ Stoa registry    │
         └─────────────────┘    └──────────────────┘
                    │
                    ▼
         ┌─────────────────┐
         │ LspClientAdapter │
         │                  │
         │ impl CompletionProvider
         │ impl SemanticsProvider
         └─────────────────┘
                    │
                    ▼
         ┌─────────────────┐
         │ editor::Editor  │
         │                  │
         │ Uses traits for  │
         │ LSP features     │
         └─────────────────┘
```

### Selection Logic

```rust
fn create_lsp_client(
    working_dir: &Path,
    languages: Arc<LanguageRegistry>,
    cx: &mut App,
) -> Option<Arc<dyn LspClient>> {
    if let Ok(socket) = std::env::var("STOA_LSP_SOCKET") {
        // Future: connect to Stoa's registry
        // Some(Arc::new(StoaLspClient::connect(&socket)))
        None // Not implemented yet
    } else {
        // Standalone: spawn servers directly
        Some(Arc::new(DirectLspClient::new(working_dir, languages, cx)))
    }
}
```

## Key Discovery: Zed's Trait-Based LSP Abstraction

**Critical finding**: Zed's Editor does NOT require `Project` for LSP. It uses trait objects:

```rust
// In editor/src/editor.rs (around line 1061)
pub struct Editor {
    completion_provider: Option<Rc<dyn CompletionProvider>>,
    semantics_provider: Option<Rc<dyn SemanticsProvider>>,
    // ...
}

// Public setters exist (around line 3020)
impl Editor {
    pub fn set_completion_provider(&mut self, provider: Option<Rc<dyn CompletionProvider>>);
    pub fn set_semantics_provider(&mut self, provider: Option<Rc<dyn SemanticsProvider>>);
}
```

This means we can implement our own LSP client that conforms to these traits, without needing the heavy `Project` infrastructure.

### CompletionProvider Trait (line ~24340 in editor.rs)

```rust
pub trait CompletionProvider {
    fn completions(
        &self,
        excerpt_id: ExcerptId,
        buffer: &Entity<Buffer>,
        buffer_position: text::Anchor,
        trigger: CompletionContext,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Task<Result<Vec<CompletionResponse>>>;

    fn resolve_completions(
        &self,
        buffer: Entity<Buffer>,
        completion_indices: Vec<usize>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        cx: &mut Context<Editor>,
    ) -> Task<Result<bool>> {
        Task::ready(Ok(false))  // Default impl
    }

    fn apply_additional_edits_for_completion(
        &self,
        buffer: Entity<Buffer>,
        completions: Rc<RefCell<Box<[Completion]>>>,
        completion_index: usize,
        push_to_history: bool,
        cx: &mut Context<Editor>,
    ) -> Task<Result<Option<language::Transaction>>> {
        Task::ready(Ok(None))  // Default impl
    }

    fn is_completion_trigger(
        &self,
        buffer: &Entity<Buffer>,
        position: language::Anchor,
        text: &str,
        trigger_in_words: bool,
        cx: &mut Context<Editor>,
    ) -> bool;

    fn show_snippets(&self) -> bool;
}
```

### SemanticsProvider Trait (line ~24277 in editor.rs)

```rust
pub trait SemanticsProvider {
    fn hover(
        &self,
        buffer: &Entity<Buffer>,
        position: text::Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<Vec<project::Hover>>>>;

    fn definitions(
        &self,
        buffer: &Entity<Buffer>,
        position: text::Anchor,
        kind: GotoDefinitionKind,
        cx: &mut App,
    ) -> Option<Task<Result<Option<Vec<LocationLink>>>>>;

    fn document_highlights(
        &self,
        buffer: &Entity<Buffer>,
        position: text::Anchor,
        cx: &mut App,
    ) -> Option<Task<Result<Vec<DocumentHighlight>>>>;

    fn inlay_hints(
        &self,
        invalidate: InvalidationStrategy,
        buffer: Entity<Buffer>,
        ranges: Vec<Range<text::Anchor>>,
        known_chunks: Option<(clock::Global, HashSet<Range<BufferRow>>)>,
        cx: &mut App,
    ) -> Option<HashMap<Range<BufferRow>, Task<Result<CacheInlayHints>>>>;

    fn supports_inlay_hints(&self, buffer: &Entity<Buffer>, cx: &mut App) -> bool;

    fn inline_values(...) -> Option<Task<...>>;
    fn applicable_inlay_chunks(...) -> Vec<...>;
    fn invalidate_inlay_hints(...);
    fn range_for_rename(...) -> Option<Task<...>>;
    fn perform_rename(...) -> Option<Task<...>>;
}
```

### Diagnostics (Not a Trait)

Diagnostics are pushed directly to the Buffer:

```rust
// In language/src/buffer.rs
impl Buffer {
    pub fn update_diagnostics(
        &mut self,
        server_id: LanguageServerId,
        diagnostics: DiagnosticSet,
        cx: &mut Context<Self>,
    ) { ... }
}
```

## Files to Create

```
crates/z/src/
├── lsp/
│   ├── mod.rs           # Module exports, LspClient trait
│   ├── types.rs         # Simplified LSP types for our interface
│   ├── direct.rs        # DirectLspClient - spawns servers
│   ├── adapter.rs       # LspClientAdapter - impl Zed traits
│   └── process.rs       # Server process management
├── lib.rs               # Add lsp module, update ZWindow
└── main.rs              # Wire up LSP on startup
```

## Implementation Phases

### Phase 1: Define LspClient Trait and Types

**File: `crates/z/src/lsp/mod.rs`**

```rust
mod adapter;
mod direct;
mod process;
mod types;

pub use adapter::LspClientAdapter;
pub use direct::DirectLspClient;
pub use types::*;

use anyhow::Result;
use gpui::Task;
use std::path::Path;

/// Trait for LSP providers - implemented by DirectLspClient (standalone)
/// and eventually StoaLspClient (when running in Stoa)
pub trait LspClient: Send + Sync + 'static {
    /// Request completions at a position
    fn completions(
        &self,
        file_path: &Path,
        position: LspPosition,
        trigger: Option<CompletionTrigger>,
    ) -> Task<Result<Vec<LspCompletion>>>;

    /// Request hover information
    fn hover(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Option<LspHover>>>;

    /// Go to definition
    fn goto_definition(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Vec<LspLocation>>>;

    /// Find references
    fn references(
        &self,
        file_path: &Path,
        position: LspPosition,
        include_declaration: bool,
    ) -> Task<Result<Vec<LspLocation>>>;

    /// Document highlights (same symbol occurrences)
    fn document_highlights(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Vec<LspDocumentHighlight>>>;

    /// Prepare rename (get valid rename range)
    fn prepare_rename(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Option<LspRange>>>;

    /// Perform rename
    fn rename(
        &self,
        file_path: &Path,
        position: LspPosition,
        new_name: String,
    ) -> Task<Result<LspWorkspaceEdit>>;

    /// Code actions (quick fixes, refactors)
    fn code_actions(
        &self,
        file_path: &Path,
        range: LspRange,
        diagnostics: Vec<LspDiagnostic>,
    ) -> Task<Result<Vec<LspCodeAction>>>;

    /// Inlay hints
    fn inlay_hints(
        &self,
        file_path: &Path,
        range: LspRange,
    ) -> Task<Result<Vec<LspInlayHint>>>;

    /// Subscribe to diagnostics updates for a file
    /// Returns a channel that receives diagnostic updates
    fn subscribe_diagnostics(
        &self,
        file_path: &Path,
    ) -> futures::channel::mpsc::UnboundedReceiver<Vec<LspDiagnostic>>;

    /// Lifecycle: file opened
    fn did_open(&self, file_path: &Path, content: &str, language_id: &str);

    /// Lifecycle: file content changed
    fn did_change(&self, file_path: &Path, content: &str, version: i32);

    /// Lifecycle: file saved
    fn did_save(&self, file_path: &Path);

    /// Lifecycle: file closed
    fn did_close(&self, file_path: &Path);
}
```

**File: `crates/z/src/lsp/types.rs`**

```rust
use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub struct LspPosition {
    pub line: u32,      // 0-indexed
    pub character: u32, // 0-indexed, UTF-16 code units
}

#[derive(Debug, Clone)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Debug, Clone)]
pub struct LspLocation {
    pub path: PathBuf,
    pub range: LspRange,
}

#[derive(Debug, Clone)]
pub struct LspCompletion {
    pub label: String,
    pub kind: LspCompletionKind,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    pub insert_text: Option<String>,
    pub insert_text_format: InsertTextFormat,
    pub text_edit: Option<LspTextEdit>,
    pub additional_text_edits: Vec<LspTextEdit>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum LspCompletionKind {
    #[default]
    Text,
    Method,
    Function,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Module,
    Property,
    Unit,
    Value,
    Enum,
    Keyword,
    Snippet,
    Color,
    File,
    Reference,
    Folder,
    EnumMember,
    Constant,
    Struct,
    Event,
    Operator,
    TypeParameter,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum InsertTextFormat {
    #[default]
    PlainText,
    Snippet,
}

#[derive(Debug, Clone)]
pub struct LspTextEdit {
    pub range: LspRange,
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub struct LspHover {
    pub contents: Vec<LspHoverContent>,
    pub range: Option<LspRange>,
}

#[derive(Debug, Clone)]
pub enum LspHoverContent {
    Text(String),
    Markdown(String),
    Code { language: String, value: String },
}

#[derive(Debug, Clone)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: LspDiagnosticSeverity,
    pub code: Option<String>,
    pub source: Option<String>,
    pub message: String,
    pub related_information: Vec<LspDiagnosticRelatedInfo>,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum LspDiagnosticSeverity {
    #[default]
    Error,
    Warning,
    Information,
    Hint,
}

#[derive(Debug, Clone)]
pub struct LspDiagnosticRelatedInfo {
    pub location: LspLocation,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct LspDocumentHighlight {
    pub range: LspRange,
    pub kind: LspDocumentHighlightKind,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum LspDocumentHighlightKind {
    #[default]
    Text,
    Read,
    Write,
}

#[derive(Debug, Clone, Default)]
pub struct LspWorkspaceEdit {
    pub changes: Vec<(PathBuf, Vec<LspTextEdit>)>,
}

#[derive(Debug, Clone)]
pub struct LspCodeAction {
    pub title: String,
    pub kind: Option<String>,
    pub diagnostics: Vec<LspDiagnostic>,
    pub edit: Option<LspWorkspaceEdit>,
    pub is_preferred: bool,
}

#[derive(Debug, Clone)]
pub struct LspInlayHint {
    pub position: LspPosition,
    pub label: String,
    pub kind: LspInlayHintKind,
    pub padding_left: bool,
    pub padding_right: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum LspInlayHintKind {
    #[default]
    Type,
    Parameter,
}

#[derive(Debug, Clone)]
pub enum CompletionTrigger {
    Invoked,
    Character(char),
    TriggerForIncomplete,
}
```

### Phase 2: Implement LspClientAdapter

This bridges our `LspClient` trait to Zed's `CompletionProvider` and `SemanticsProvider`.

**File: `crates/z/src/lsp/adapter.rs`**

```rust
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use editor::{CompletionProvider, SemanticsProvider};
use gpui::{App, Context, Task, Window};
use language::{Buffer, LanguageServerId};
use project::{Completion, CompletionResponse, DocumentHighlight, Hover, LocationLink};
use text::Anchor;

use super::{LspClient, LspPosition};

/// Adapts our LspClient to Zed's CompletionProvider + SemanticsProvider traits
pub struct LspClientAdapter {
    client: Arc<dyn LspClient>,
    file_path: PathBuf,
    server_id: LanguageServerId,
}

impl LspClientAdapter {
    pub fn new(client: Arc<dyn LspClient>, file_path: PathBuf) -> Self {
        Self {
            client,
            file_path,
            server_id: LanguageServerId(0), // We only have one server per file
        }
    }

    fn anchor_to_position(&self, anchor: Anchor, buffer: &Buffer) -> LspPosition {
        let point = anchor.to_point(buffer);
        LspPosition {
            line: point.row,
            character: point.column,
        }
    }
}

impl CompletionProvider for LspClientAdapter {
    fn completions(
        &self,
        _excerpt_id: editor::ExcerptId,
        buffer: &gpui::Entity<Buffer>,
        buffer_position: Anchor,
        trigger: lsp::CompletionContext,
        _window: &mut Window,
        cx: &mut Context<editor::Editor>,
    ) -> Task<Result<Vec<CompletionResponse>>> {
        let buffer = buffer.read(cx);
        let position = self.anchor_to_position(buffer_position, buffer);
        let trigger = convert_trigger(trigger);
        let client = self.client.clone();
        let file_path = self.file_path.clone();
        let server_id = self.server_id;

        cx.background_spawn(async move {
            let completions = client.completions(&file_path, position, trigger).await?;
            Ok(vec![CompletionResponse {
                completions: completions
                    .into_iter()
                    .map(|c| convert_completion(c, server_id))
                    .collect(),
                is_incomplete: false,
            }])
        })
    }

    fn is_completion_trigger(
        &self,
        buffer: &gpui::Entity<Buffer>,
        _position: Anchor,
        text: &str,
        _trigger_in_words: bool,
        cx: &mut Context<editor::Editor>,
    ) -> bool {
        // Check if this character is a completion trigger for the language
        let buffer = buffer.read(cx);
        buffer.completion_triggers().contains(text)
    }

    fn show_snippets(&self) -> bool {
        true
    }
}

impl SemanticsProvider for LspClientAdapter {
    fn hover(
        &self,
        buffer: &gpui::Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Option<Vec<Hover>>>> {
        let buffer = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            match client.hover(&file_path, pos).await {
                Ok(Some(hover)) => Some(vec![convert_hover(hover)]),
                Ok(None) => None,
                Err(e) => {
                    log::error!("Hover failed: {}", e);
                    None
                }
            }
        }))
    }

    fn definitions(
        &self,
        buffer: &gpui::Entity<Buffer>,
        position: Anchor,
        _kind: editor::GotoDefinitionKind,
        cx: &mut App,
    ) -> Option<Task<Result<Option<Vec<LocationLink>>>>> {
        let buffer = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            let locations = client.goto_definition(&file_path, pos).await?;
            if locations.is_empty() {
                Ok(None)
            } else {
                Ok(Some(locations.into_iter().map(convert_location).collect()))
            }
        }))
    }

    fn document_highlights(
        &self,
        buffer: &gpui::Entity<Buffer>,
        position: Anchor,
        cx: &mut App,
    ) -> Option<Task<Result<Vec<DocumentHighlight>>>> {
        let buffer = buffer.read(cx);
        let pos = self.anchor_to_position(position, buffer);
        let client = self.client.clone();
        let file_path = self.file_path.clone();

        Some(cx.background_spawn(async move {
            let highlights = client.document_highlights(&file_path, pos).await?;
            Ok(highlights.into_iter().map(convert_highlight).collect())
        }))
    }

    fn supports_inlay_hints(&self, _buffer: &gpui::Entity<Buffer>, _cx: &mut App) -> bool {
        true
    }

    // ... implement other methods similarly
    // For MVP, can return None/empty for less critical methods
}

// Conversion functions between our types and Zed's types
fn convert_trigger(trigger: lsp::CompletionContext) -> Option<super::CompletionTrigger> {
    // ... conversion logic
}

fn convert_completion(c: super::LspCompletion, server_id: LanguageServerId) -> Completion {
    // ... conversion logic
}

fn convert_hover(h: super::LspHover) -> Hover {
    // ... conversion logic
}

fn convert_location(l: super::LspLocation) -> LocationLink {
    // ... conversion logic
}

fn convert_highlight(h: super::LspDocumentHighlight) -> DocumentHighlight {
    // ... conversion logic
}
```

### Phase 3: Implement DirectLspClient

This spawns and manages LSP servers directly.

**File: `crates/z/src/lsp/process.rs`**

```rust
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result};
use futures::channel::mpsc;
use parking_lot::Mutex;

/// Manages a single LSP server process
pub struct LspServerProcess {
    process: Child,
    stdin: std::process::ChildStdin,
    pending_requests: Arc<Mutex<HashMap<u64, oneshot::Sender<serde_json::Value>>>>,
    next_request_id: Arc<Mutex<u64>>,
}

impl LspServerProcess {
    pub fn spawn(command: &str, args: &[&str], working_dir: &Path) -> Result<Self> {
        let mut process = Command::new(command)
            .args(args)
            .current_dir(working_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Failed to spawn LSP server")?;

        let stdin = process.stdin.take().unwrap();
        let stdout = process.stdout.take().unwrap();

        // Spawn reader task for stdout
        // ... handle JSON-RPC messages

        Ok(Self {
            process,
            stdin,
            pending_requests: Arc::new(Mutex::new(HashMap::new())),
            next_request_id: Arc::new(Mutex::new(0)),
        })
    }

    pub async fn request<R: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: impl serde::Serialize,
    ) -> Result<R> {
        // Send JSON-RPC request, await response
        // ... implementation
    }

    pub fn notify(&self, method: &str, params: impl serde::Serialize) -> Result<()> {
        // Send JSON-RPC notification (no response expected)
        // ... implementation
    }
}

impl Drop for LspServerProcess {
    fn drop(&mut self) {
        // Send shutdown request, then exit notification
        let _ = self.process.kill();
    }
}
```

**File: `crates/z/src/lsp/direct.rs`**

```rust
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use futures::channel::mpsc;
use gpui::{App, BackgroundExecutor, Task};
use language::LanguageRegistry;
use parking_lot::Mutex;

use super::process::LspServerProcess;
use super::types::*;
use super::LspClient;

/// Direct LSP client that spawns and manages servers locally
/// Used for standalone z operation (not inside Stoa)
pub struct DirectLspClient {
    working_dir: PathBuf,
    languages: Arc<LanguageRegistry>,
    executor: BackgroundExecutor,
    
    /// Active servers by language name
    servers: Mutex<HashMap<String, Arc<LspServerProcess>>>,
    
    /// Diagnostic subscribers by file path
    diagnostic_subscribers: Mutex<HashMap<PathBuf, Vec<mpsc::UnboundedSender<Vec<LspDiagnostic>>>>>,
    
    /// File versions for didChange
    file_versions: Mutex<HashMap<PathBuf, i32>>,
}

impl DirectLspClient {
    pub fn new(working_dir: &Path, languages: Arc<LanguageRegistry>, cx: &App) -> Self {
        Self {
            working_dir: working_dir.to_path_buf(),
            languages,
            executor: cx.background_executor().clone(),
            servers: Mutex::new(HashMap::new()),
            diagnostic_subscribers: Mutex::new(HashMap::new()),
            file_versions: Mutex::new(HashMap::new()),
        }
    }

    /// Get or start the LSP server for a given language
    fn get_or_start_server(&self, language_id: &str) -> Result<Arc<LspServerProcess>> {
        let mut servers = self.servers.lock();
        
        if let Some(server) = servers.get(language_id) {
            return Ok(server.clone());
        }

        // Determine server command based on language
        let (command, args) = self.server_command_for_language(language_id)?;
        
        let server = Arc::new(LspServerProcess::spawn(&command, &args, &self.working_dir)?);
        
        // Send initialize request
        // ... 

        servers.insert(language_id.to_string(), server.clone());
        Ok(server)
    }

    fn server_command_for_language(&self, language_id: &str) -> Result<(String, Vec<&'static str>)> {
        match language_id {
            "rust" => Ok(("rust-analyzer".to_string(), vec![])),
            "typescript" | "javascript" => Ok(("typescript-language-server".to_string(), vec!["--stdio"])),
            "python" => Ok(("pyright-langserver".to_string(), vec!["--stdio"])),
            "go" => Ok(("gopls".to_string(), vec![])),
            _ => anyhow::bail!("No LSP server configured for language: {}", language_id),
        }
    }

    fn language_id_for_path(&self, path: &Path) -> Option<String> {
        let ext = path.extension()?.to_str()?;
        match ext {
            "rs" => Some("rust".to_string()),
            "ts" | "tsx" => Some("typescript".to_string()),
            "js" | "jsx" => Some("javascript".to_string()),
            "py" => Some("python".to_string()),
            "go" => Some("go".to_string()),
            _ => None,
        }
    }

    fn broadcast_diagnostics(&self, path: &Path, diagnostics: Vec<LspDiagnostic>) {
        let subscribers = self.diagnostic_subscribers.lock();
        if let Some(senders) = subscribers.get(path) {
            for sender in senders {
                let _ = sender.unbounded_send(diagnostics.clone());
            }
        }
    }
}

impl LspClient for DirectLspClient {
    fn completions(
        &self,
        file_path: &Path,
        position: LspPosition,
        trigger: Option<CompletionTrigger>,
    ) -> Task<Result<Vec<LspCompletion>>> {
        let language_id = match self.language_id_for_path(file_path) {
            Some(id) => id,
            None => return Task::ready(Ok(vec![])),
        };

        let server = match self.get_or_start_server(&language_id) {
            Ok(s) => s,
            Err(e) => return Task::ready(Err(e)),
        };

        let file_path = file_path.to_path_buf();
        self.executor.spawn(async move {
            let params = lsp_types::CompletionParams {
                text_document_position: lsp_types::TextDocumentPositionParams {
                    text_document: lsp_types::TextDocumentIdentifier {
                        uri: lsp_types::Url::from_file_path(&file_path).unwrap(),
                    },
                    position: lsp_types::Position {
                        line: position.line,
                        character: position.character,
                    },
                },
                context: trigger.map(|t| lsp_types::CompletionContext {
                    trigger_kind: match t {
                        CompletionTrigger::Invoked => lsp_types::CompletionTriggerKind::INVOKED,
                        CompletionTrigger::Character(_) => lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER,
                        CompletionTrigger::TriggerForIncomplete => lsp_types::CompletionTriggerKind::TRIGGER_FOR_INCOMPLETE_COMPLETIONS,
                    },
                    trigger_character: match t {
                        CompletionTrigger::Character(c) => Some(c.to_string()),
                        _ => None,
                    },
                }),
                ..Default::default()
            };

            let response: lsp_types::CompletionResponse = server.request("textDocument/completion", params).await?;
            
            // Convert response to our types
            let completions = match response {
                lsp_types::CompletionResponse::Array(items) => items,
                lsp_types::CompletionResponse::List(list) => list.items,
            };

            Ok(completions.into_iter().map(convert_lsp_completion).collect())
        })
    }

    fn hover(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Option<LspHover>>> {
        // Similar pattern to completions
        // ...
    }

    fn goto_definition(
        &self,
        file_path: &Path,
        position: LspPosition,
    ) -> Task<Result<Vec<LspLocation>>> {
        // Similar pattern
        // ...
    }

    fn subscribe_diagnostics(
        &self,
        file_path: &Path,
    ) -> mpsc::UnboundedReceiver<Vec<LspDiagnostic>> {
        let (tx, rx) = mpsc::unbounded();
        let mut subscribers = self.diagnostic_subscribers.lock();
        subscribers
            .entry(file_path.to_path_buf())
            .or_insert_with(Vec::new)
            .push(tx);
        rx
    }

    fn did_open(&self, file_path: &Path, content: &str, language_id: &str) {
        if let Ok(server) = self.get_or_start_server(language_id) {
            let params = lsp_types::DidOpenTextDocumentParams {
                text_document: lsp_types::TextDocumentItem {
                    uri: lsp_types::Url::from_file_path(file_path).unwrap(),
                    language_id: language_id.to_string(),
                    version: 1,
                    text: content.to_string(),
                },
            };
            let _ = server.notify("textDocument/didOpen", params);
            self.file_versions.lock().insert(file_path.to_path_buf(), 1);
        }
    }

    fn did_change(&self, file_path: &Path, content: &str, _version: i32) {
        let language_id = match self.language_id_for_path(file_path) {
            Some(id) => id,
            None => return,
        };

        if let Ok(server) = self.get_or_start_server(&language_id) {
            let mut versions = self.file_versions.lock();
            let version = versions.entry(file_path.to_path_buf()).or_insert(0);
            *version += 1;

            let params = lsp_types::DidChangeTextDocumentParams {
                text_document: lsp_types::VersionedTextDocumentIdentifier {
                    uri: lsp_types::Url::from_file_path(file_path).unwrap(),
                    version: *version,
                },
                content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: content.to_string(),
                }],
            };
            let _ = server.notify("textDocument/didChange", params);
        }
    }

    fn did_save(&self, file_path: &Path) {
        let language_id = match self.language_id_for_path(file_path) {
            Some(id) => id,
            None => return,
        };

        if let Ok(server) = self.get_or_start_server(&language_id) {
            let params = lsp_types::DidSaveTextDocumentParams {
                text_document: lsp_types::TextDocumentIdentifier {
                    uri: lsp_types::Url::from_file_path(file_path).unwrap(),
                },
                text: None,
            };
            let _ = server.notify("textDocument/didSave", params);
        }
    }

    fn did_close(&self, file_path: &Path) {
        let language_id = match self.language_id_for_path(file_path) {
            Some(id) => id,
            None => return,
        };

        if let Ok(server) = self.get_or_start_server(&language_id) {
            let params = lsp_types::DidCloseTextDocumentParams {
                text_document: lsp_types::TextDocumentIdentifier {
                    uri: lsp_types::Url::from_file_path(file_path).unwrap(),
                },
            };
            let _ = server.notify("textDocument/didClose", params);
        }

        // Remove from subscribers
        self.diagnostic_subscribers.lock().remove(file_path);
        self.file_versions.lock().remove(file_path);
    }

    // Implement remaining methods...
}

fn convert_lsp_completion(item: lsp_types::CompletionItem) -> LspCompletion {
    LspCompletion {
        label: item.label,
        kind: item.kind.map(convert_completion_kind).unwrap_or_default(),
        detail: item.detail,
        documentation: item.documentation.map(|d| match d {
            lsp_types::Documentation::String(s) => s,
            lsp_types::Documentation::MarkupContent(m) => m.value,
        }),
        insert_text: item.insert_text,
        insert_text_format: match item.insert_text_format {
            Some(lsp_types::InsertTextFormat::SNIPPET) => InsertTextFormat::Snippet,
            _ => InsertTextFormat::PlainText,
        },
        text_edit: item.text_edit.map(|e| match e {
            lsp_types::CompletionTextEdit::Edit(edit) => LspTextEdit {
                range: convert_range(edit.range),
                new_text: edit.new_text,
            },
            lsp_types::CompletionTextEdit::InsertAndReplace(edit) => LspTextEdit {
                range: convert_range(edit.insert),
                new_text: edit.new_text,
            },
        }),
        additional_text_edits: item
            .additional_text_edits
            .unwrap_or_default()
            .into_iter()
            .map(|e| LspTextEdit {
                range: convert_range(e.range),
                new_text: e.new_text,
            })
            .collect(),
        sort_text: item.sort_text,
        filter_text: item.filter_text,
    }
}

fn convert_completion_kind(kind: lsp_types::CompletionItemKind) -> LspCompletionKind {
    match kind {
        lsp_types::CompletionItemKind::METHOD => LspCompletionKind::Method,
        lsp_types::CompletionItemKind::FUNCTION => LspCompletionKind::Function,
        lsp_types::CompletionItemKind::CONSTRUCTOR => LspCompletionKind::Constructor,
        lsp_types::CompletionItemKind::FIELD => LspCompletionKind::Field,
        lsp_types::CompletionItemKind::VARIABLE => LspCompletionKind::Variable,
        lsp_types::CompletionItemKind::CLASS => LspCompletionKind::Class,
        lsp_types::CompletionItemKind::INTERFACE => LspCompletionKind::Interface,
        lsp_types::CompletionItemKind::MODULE => LspCompletionKind::Module,
        lsp_types::CompletionItemKind::PROPERTY => LspCompletionKind::Property,
        lsp_types::CompletionItemKind::KEYWORD => LspCompletionKind::Keyword,
        lsp_types::CompletionItemKind::SNIPPET => LspCompletionKind::Snippet,
        lsp_types::CompletionItemKind::STRUCT => LspCompletionKind::Struct,
        lsp_types::CompletionItemKind::CONSTANT => LspCompletionKind::Constant,
        _ => LspCompletionKind::Text,
    }
}

fn convert_range(range: lsp_types::Range) -> LspRange {
    LspRange {
        start: LspPosition {
            line: range.start.line,
            character: range.start.character,
        },
        end: LspPosition {
            line: range.end.line,
            character: range.end.character,
        },
    }
}
```

### Phase 4: Wire Up in ZWindow

**Updates to `crates/z/src/lib.rs`**

```rust
// Add to imports
pub mod lsp;

use lsp::{DirectLspClient, LspClient, LspClientAdapter};

// Update ZWindow struct
pub struct ZWindow {
    pub path: PathBuf,
    pub buffer: Entity<language::Buffer>,
    pub editor: Entity<editor::Editor>,
    pub languages: Arc<LanguageRegistry>,
    pub working_dir: PathBuf,
    leader_menu: Option<Entity<LeaderMenu>>,
    file_finder: Option<Entity<FileFinder>>,
    lsp_client: Option<Arc<dyn LspClient>>,  // NEW
}

// Update ZWindow::new
impl ZWindow {
    pub fn new(
        path: PathBuf,
        initial_text: String,
        languages: Arc<LanguageRegistry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // ... existing buffer/editor setup ...

        let working_dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        // Create LSP client (DirectLspClient for standalone, or connect to Stoa)
        let lsp_client: Option<Arc<dyn LspClient>> = if std::env::var("STOA_LSP_SOCKET").is_ok() {
            // Future: connect to Stoa's LSP registry
            None
        } else {
            // Standalone mode: spawn servers directly
            Some(Arc::new(DirectLspClient::new(&working_dir, languages.clone(), cx)))
        };

        // Wire up LSP to editor
        if let Some(client) = &lsp_client {
            let adapter = Rc::new(LspClientAdapter::new(client.clone(), path.clone()));
            
            editor.update(cx, |editor, _| {
                editor.set_completion_provider(Some(adapter.clone()));
                editor.set_semantics_provider(Some(adapter));
            });

            // Notify LSP of file open
            let language_id = detect_language_id(&path);
            client.did_open(&path, &initial_text, &language_id);

            // Subscribe to diagnostics
            let diagnostics_rx = client.subscribe_diagnostics(&path);
            let buffer_handle = buffer.clone();
            cx.spawn(async move |_this, cx| {
                use futures::StreamExt;
                let mut rx = diagnostics_rx;
                while let Some(diagnostics) = rx.next().await {
                    buffer_handle
                        .update(cx, |buffer, cx| {
                            let diagnostic_set = convert_diagnostics_to_set(diagnostics);
                            buffer.update_diagnostics(
                                language::LanguageServerId(0),
                                diagnostic_set,
                                cx,
                            );
                        })
                        .ok();
                }
            })
            .detach();
        }

        Self {
            path,
            buffer,
            editor,
            languages,
            working_dir,
            leader_menu: None,
            file_finder: None,
            lsp_client,
        }
    }
}

// Helper to detect language ID from file path
fn detect_language_id(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| match ext {
            "rs" => "rust",
            "ts" | "tsx" => "typescript",
            "js" | "jsx" => "javascript",
            "py" => "python",
            "go" => "go",
            "c" | "h" => "c",
            "cpp" | "cc" | "cxx" | "hpp" => "cpp",
            _ => "plaintext",
        })
        .unwrap_or("plaintext")
        .to_string()
}

fn convert_diagnostics_to_set(diagnostics: Vec<lsp::LspDiagnostic>) -> language::DiagnosticSet {
    // Convert our diagnostic types to Zed's DiagnosticSet
    // ...
}
```

### Phase 5: Handle Buffer Changes

Need to notify LSP when buffer content changes:

```rust
// In ZWindow, subscribe to buffer changes
cx.subscribe(&buffer, |this, _buffer, event, cx| {
    if let language::BufferEvent::Edited = event {
        if let Some(client) = &this.lsp_client {
            let content = this.buffer.read(cx).text();
            let version = this.buffer.read(cx).version();
            client.did_change(&this.path, &content, version.timestamp as i32);
        }
    }
})
.detach();
```

## Dependencies to Add

**Update `crates/z/Cargo.toml`**:

```toml
[dependencies]
# ... existing deps ...

# For LSP protocol types
lsp-types = "0.95"

# For JSON-RPC
serde_json.workspace = true

# For async channels
futures.workspace = true
```

## Testing Plan

### Unit Tests

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    async fn test_lsp_client_trait() {
        // Test that DirectLspClient implements LspClient correctly
    }

    #[gpui::test]
    async fn test_adapter_completion_provider() {
        // Test that LspClientAdapter implements CompletionProvider
    }

    #[gpui::test]
    async fn test_adapter_semantics_provider() {
        // Test that LspClientAdapter implements SemanticsProvider
    }
}
```

### Integration Test

```bash
#!/bin/bash
# Test LSP with rust-analyzer

# Ensure rust-analyzer is installed
which rust-analyzer || cargo install rust-analyzer

# Create test file
mkdir -p /tmp/z-lsp-test
cat > /tmp/z-lsp-test/src/main.rs << 'EOF'
fn main() {
    let x: i32 = 42;
    println!("{}", x);
}
EOF

cat > /tmp/z-lsp-test/Cargo.toml << 'EOF'
[package]
name = "test"
version = "0.1.0"
edition = "2021"
EOF

# Run z and test completions work
cd ~/code/zed
cargo run -p z -- /tmp/z-lsp-test/src/main.rs

# Manual test: type "x." and verify completions appear
```

## Potential Issues and Mitigations

### Issue 1: LSP Server Not Found

**Problem**: User doesn't have rust-analyzer installed.

**Mitigation**: 
- Log clear error message
- Gracefully degrade (editor works, just no LSP features)
- Consider bundling or auto-downloading servers (future enhancement)

### Issue 2: Slow Server Startup

**Problem**: rust-analyzer can take seconds to initialize on large projects.

**Mitigation**:
- Show "LSP initializing..." in status bar
- Cache server processes across file opens in same workspace
- Use incremental sync instead of full document sync

### Issue 3: Type Conversion Complexity

**Problem**: Many types to convert between our types, lsp-types, and Zed's types.

**Mitigation**:
- Start with minimal subset (completions, hover, goto-def)
- Add more features incrementally
- Create clear conversion modules

### Issue 4: Diagnostics Timing

**Problem**: Diagnostics arrive asynchronously, need to update UI.

**Mitigation**:
- Use GPUI's `cx.spawn()` for async handling
- Buffer updates trigger re-render automatically
- Debounce rapid diagnostic updates

## Future Enhancements

1. **StoaLspClient**: Connect to Stoa's central LSP registry
2. **Multi-file support**: Share LSP servers across multiple open files
3. **Workspace symbols**: Project-wide symbol search
4. **Signature help**: Parameter hints while typing
5. **Code actions**: Quick fixes and refactoring
6. **Format on save**: Auto-formatting via LSP

## References

### Key Files in Zed Codebase

- `crates/editor/src/editor.rs` - CompletionProvider/SemanticsProvider traits (lines 24277-24400, 24700-24800)
- `crates/lsp/src/lsp.rs` - LSP protocol implementation
- `crates/language/src/buffer.rs` - Buffer.update_diagnostics()
- `crates/project/src/lsp_store.rs` - Zed's full LSP management (reference, not needed)

### LSP Specification

- https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/

### Language Servers

- rust-analyzer: https://rust-analyzer.github.io/
- typescript-language-server: https://github.com/typescript-language-server/typescript-language-server
- pyright: https://github.com/microsoft/pyright
