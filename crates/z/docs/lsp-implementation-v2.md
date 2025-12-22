# LSP Implementation v2: Using Zed's LanguageServer

## Lessons from v1

The initial implementation created stub infrastructure but made a critical mistake: planning to reimplement LSP transport from scratch. Zed's `crates/lsp/src/lsp.rs` already handles:
- Stdio framing (Content-Length headers)
- JSON-RPC request/response routing
- Request cancellation and timeouts
- Shutdown handshake
- Notification handling

**Key principle: Use `lsp::LanguageServer` directly, focus only on orchestration.**

## Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                      ZWindow                                │
│  - Owns LspRegistry                                         │
│  - Wires providers to Editor                                │
└─────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────┐
│                     LspRegistry                             │
│  - Tracks active servers by (language, workspace_root)      │
│  - Spawns servers on demand via lsp::LanguageServer::new()  │
│  - Allocates LanguageServerId                               │
│  - Routes requests to appropriate server                    │
└─────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────┐
│               lsp::LanguageServer (Zed's)                   │
│  - Handles all transport (stdio, JSON-RPC)                  │
│  - Manages initialization handshake                         │
│  - Provides request/notify methods                          │
│  - Emits notifications via subscriptions                    │
└─────────────────────────────────────────────────────────────┘
```

## Phase 1: Single-file rust-analyzer (MVP)

**Goal**: Get completions, hover, and go-to-definition working for a single Rust file.

### 1.1 Spawn LanguageServer

Use Zed's existing `LanguageServer::new()`:

```rust
use lsp::{LanguageServer, LanguageServerBinary, LanguageServerId};

let binary = LanguageServerBinary {
    path: PathBuf::from("rust-analyzer"),
    arguments: vec![],
    env: None,
};

let server = LanguageServer::new(
    Arc::new(Mutex::new(None)), // stderr capture
    LanguageServerId(0),
    LanguageServerName::new_static("rust-analyzer"),
    binary,
    &workspace_root,
    None, // code_action_kinds
    None, // workspace_folders
    cx,
)?;
```

### 1.2 Initialize the server

```rust
let init_params = lsp::InitializeParams {
    process_id: Some(std::process::id()),
    root_uri: lsp::Url::from_file_path(&workspace_root).ok(),
    capabilities: lsp::ClientCapabilities {
        text_document: Some(lsp::TextDocumentClientCapabilities {
            completion: Some(lsp::CompletionClientCapabilities {
                completion_item: Some(lsp::CompletionItemCapability {
                    snippet_support: Some(true),
                    resolve_support: Some(lsp::CompletionItemCapabilityResolveSupport {
                        properties: vec![
                            "documentation".into(),
                            "additionalTextEdits".into(),
                        ],
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            // ... other capabilities
            ..Default::default()
        }),
        ..Default::default()
    },
    ..Default::default()
};

// LanguageServer::initialize() handles the handshake
server.initialize(init_params, config, cx).await?;
```

### 1.3 Fix position conversion (UTF-16)

**Critical**: LSP uses UTF-16 code units, not byte offsets or Unicode scalar positions.

Use Zed's existing utilities:

```rust
use language::{PointUtf16, ToPointUtf16};
use lsp::{point_to_lsp, range_to_lsp, range_from_lsp};

// Converting anchor to LSP position
fn anchor_to_lsp_position(anchor: Anchor, buffer: &Buffer) -> lsp::Position {
    let point_utf16 = anchor.to_point_utf16(buffer);
    point_to_lsp(point_utf16)
}

// Converting LSP range back to anchors
fn lsp_range_to_anchors(
    range: lsp::Range,
    buffer: &Buffer,
) -> Range<Anchor> {
    let start = buffer.anchor_before(
        buffer.point_utf16_to_offset(PointUtf16::new(range.start.line, range.start.character))
    );
    let end = buffer.anchor_after(
        buffer.point_utf16_to_offset(PointUtf16::new(range.end.line, range.end.character))
    );
    start..end
}
```

### 1.4 Wire up CompletionProvider

The adapter should:
1. Convert position to UTF-16
2. Call `server.request::<lsp::request::Completion>(params)`
3. Convert response to `project::Completion` with proper ranges

### 1.5 Automated testing

Use Zed's `FakeLspAdapter` pattern instead of requiring manual rust-analyzer installation:

```rust
#[gpui::test]
async fn test_lsp_completions(cx: &mut TestAppContext) {
    // Create a fake LSP that responds to completion requests
    let fake_server = FakeLspAdapter::new();
    fake_server.handle_request::<lsp::request::Completion, _, _>(|params| async move {
        Ok(Some(lsp::CompletionResponse::Array(vec![
            lsp::CompletionItem {
                label: "test_completion".into(),
                ..Default::default()
            },
        ])))
    });
    
    // Wire up and verify completions appear
}
```

### 1.6 Files to modify

- `crates/z/src/lsp/mod.rs` - Simplify to just re-export and define LspRegistry
- `crates/z/src/lsp/registry.rs` - New: server lifecycle management
- `crates/z/src/lsp/adapter.rs` - Fix UTF-16 conversion, use real server
- `crates/z/src/lsp/types.rs` - May be able to remove (use lsp:: types directly)
- `crates/z/src/lsp/direct.rs` - Remove (replaced by registry)
- `crates/z/src/lsp/process.rs` - Remove (LanguageServer handles this)

---

## Phase 2: Workspace root detection

**Goal**: Find the correct workspace root for multi-file projects.

### 2.1 Root detection heuristics

```rust
fn find_workspace_root(file_path: &Path) -> PathBuf {
    let markers = &[
        "Cargo.toml",      // Rust
        "package.json",    // JS/TS
        "pyproject.toml",  // Python
        "go.mod",          // Go
        ".git",            // Fallback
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
    
    // Fallback to file's directory
    file_path.parent().unwrap_or(Path::new("/")).to_path_buf()
}
```

### 2.2 Server keying

Key servers by `(language_id, workspace_root)`:

```rust
struct ServerKey {
    language: String,
    root: PathBuf,
}

struct LspRegistry {
    servers: HashMap<ServerKey, Arc<LanguageServer>>,
    next_server_id: usize,
}
```

### 2.3 Handle file outside workspace

If a file is opened outside any detected workspace:
- Use file's parent directory as root
- Consider: should we support workspaceFolders for multi-root?

---

## Phase 3: Full completion lifecycle

**Goal**: Make completions actually work with imports, snippets, etc.

### 3.1 Implement resolve_completions

rust-analyzer (and others) return minimal completion items initially, then resolve details on demand:

```rust
fn resolve_completions(
    &self,
    buffer: Entity<Buffer>,
    completion_indices: Vec<usize>,
    completions: Rc<RefCell<Box<[Completion]>>>,
    cx: &mut Context<Editor>,
) -> Task<Result<bool>> {
    cx.spawn(async move |_, cx| {
        for idx in completion_indices {
            let completion = &completions.borrow()[idx];
            if let CompletionSource::Lsp { lsp_completion, resolved, .. } = &completion.source {
                if !resolved {
                    let resolved = server
                        .request::<lsp::request::ResolveCompletionItem>(
                            (**lsp_completion).clone()
                        )
                        .await?;
                    // Update completion with resolved data
                }
            }
        }
        Ok(true)
    })
}
```

### 3.2 Implement apply_additional_edits_for_completion

When a completion is confirmed, apply any additional edits (like adding imports):

```rust
fn apply_additional_edits_for_completion(
    &self,
    buffer: Entity<Buffer>,
    completions: Rc<RefCell<Box<[Completion]>>>,
    completion_index: usize,
    push_to_history: bool,
    cx: &mut Context<Editor>,
) -> Task<Result<Option<language::Transaction>>> {
    // Get additionalTextEdits from the resolved completion
    // Convert to buffer edits using proper UTF-16 conversion
    // Apply as a transaction
}
```

---

## Phase 4: Diagnostics

**Goal**: Show errors/warnings from the language server.

### 4.1 LanguageServerId allocation

Each server needs a unique ID for diagnostic attribution:

```rust
impl LspRegistry {
    fn next_server_id(&mut self) -> LanguageServerId {
        let id = self.next_id;
        self.next_id += 1;
        LanguageServerId(id)
    }
}
```

### 4.2 Subscribe to publishDiagnostics

```rust
server.on_notification::<lsp::notification::PublishDiagnostics, _>({
    let buffer = buffer.downgrade();
    let server_id = server_id;
    move |params, cx| {
        if let Some(buffer) = buffer.upgrade() {
            buffer.update(cx, |buffer, cx| {
                let diagnostics = params.diagnostics
                    .into_iter()
                    .map(|d| convert_diagnostic(d, buffer))
                    .collect();
                buffer.update_diagnostics(server_id, diagnostics, cx);
            });
        }
    }
});
```

### 4.3 Lifecycle cleanup

On file close:
- Send `textDocument/didClose`
- Clear diagnostics: `buffer.update_diagnostics(server_id, DiagnosticSet::new(), cx)`
- Remove diagnostic subscribers
- Consider: when to shut down server (no more files from that workspace?)

---

## Phase 5: Incremental sync

**Goal**: Efficient buffer synchronization.

### 5.1 Negotiate sync kind

Check server capabilities after initialization:

```rust
let sync_kind = server.capabilities()
    .text_document_sync
    .as_ref()
    .and_then(|sync| match sync {
        lsp::TextDocumentSyncCapability::Kind(kind) => Some(*kind),
        lsp::TextDocumentSyncCapability::Options(opts) => opts.change,
    })
    .unwrap_or(lsp::TextDocumentSyncKind::FULL);
```

### 5.2 Incremental edits

For `TextDocumentSyncKind::INCREMENTAL`:

```rust
fn did_change_incremental(
    &self,
    buffer: &Buffer,
    edits: &[text::Edit<usize>],
    version: i32,
) {
    let content_changes: Vec<_> = edits.iter().map(|edit| {
        let range = lsp::Range {
            start: point_to_lsp(buffer.offset_to_point_utf16(edit.old.start)),
            end: point_to_lsp(buffer.offset_to_point_utf16(edit.old.end)),
        };
        lsp::TextDocumentContentChangeEvent {
            range: Some(range),
            range_length: None,
            text: edit.new.text.to_string(),
        }
    }).collect();
    
    server.notify::<lsp::notification::DidChangeTextDocument>(
        lsp::DidChangeTextDocumentParams {
            text_document: lsp::VersionedTextDocumentIdentifier {
                uri,
                version,
            },
            content_changes,
        }
    );
}
```

### 5.3 Version counter

Use a proper monotonic counter per document:

```rust
struct OpenDocument {
    version: i32,
    // ...
}

impl OpenDocument {
    fn next_version(&mut self) -> i32 {
        self.version += 1;
        self.version
    }
}
```

---

## Testing Strategy

### Unit tests with FakeLspAdapter

```rust
#[gpui::test]
async fn test_completion_with_additional_edits(cx: &mut TestAppContext) {
    // Setup fake server that returns completion with additionalTextEdits
    // Verify the import is added when completion is confirmed
}

#[gpui::test]
async fn test_utf16_position_handling(cx: &mut TestAppContext) {
    // Create buffer with emoji/CJK characters
    // Request completion at position after multi-byte chars
    // Verify correct position is sent to server
}

#[gpui::test]
async fn test_diagnostics_lifecycle(cx: &mut TestAppContext) {
    // Open file, receive diagnostics
    // Close file, verify diagnostics cleared
}
```

### Integration test (optional, requires rust-analyzer)

```rust
#[gpui::test]
#[ignore] // Requires rust-analyzer installed
async fn test_real_rust_analyzer(cx: &mut TestAppContext) {
    // Spawn real rust-analyzer
    // Open a .rs file
    // Request completion, verify real results
}
```

---

## Migration from v1

The v1 implementation created these files:
- `lsp/mod.rs` - Keep, simplify
- `lsp/types.rs` - Remove (use lsp:: types)
- `lsp/direct.rs` - Remove (replaced by registry)
- `lsp/process.rs` - Remove (LanguageServer handles this)
- `lsp/adapter.rs` - Keep, fix UTF-16 conversion

New files:
- `lsp/registry.rs` - Server lifecycle management

---

## Open Questions

1. **Stoa integration**: When z runs inside Stoa, should Stoa own the LspRegistry? For now, keep it in z; refactor later.

2. **Multiple language servers per file**: Some setups use multiple servers (e.g., TypeScript + ESLint). Defer to Phase 6.

3. **Server crash recovery**: What happens if rust-analyzer crashes? Need restart logic.

4. **Binary discovery**: How to find rust-analyzer? For now, assume it's in PATH. Could add config later.

---

## References

### Key Zed files
- `crates/lsp/src/lsp.rs` - LanguageServer implementation
- `crates/project/src/lsp_store.rs` - How Zed manages multiple servers
- `crates/language/src/buffer.rs` - Buffer.update_diagnostics()
- `crates/language/src/proto.rs` - UTF-16 conversion utilities

### LSP Specification
- https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/
