# LSP Implementation v4: Diagnostics and Cross-File Navigation

## What v3 Accomplished

v3 focused on correctness and testing:
- ✅ Completion correctness: InsertAndReplace uses `replace` range, `insert_range` set, `lsp_defaults` propagated
- ✅ Go-to-definition: Same-file navigation working
- ✅ Sync kind negotiation: `sync_kind` tracked, `NONE` respected
- ✅ Robust position clipping: All LSP→anchor conversions use `clip_point_utf16`
- ✅ didClose on window close
- ✅ Tests for completion extraction, go-to-definition, sync_kind detection

**30 tests passing, clippy clean.**

---

## v4 Goals

**Theme**: User-visible features and cross-file operations.

1. **Diagnostics** - The most impactful missing feature for code editing
2. **Cross-file go-to-definition** - Complete the navigation story
3. **Workspace symbols** - Search for symbols across files
4. **Code actions** (basic) - Quick fixes and refactors

**Explicitly deferred to v5**:
- Rename (multi-file edits, complex UI)
- Incremental sync (requires buffer to expose edit ranges)
- References/Find all references
- Document symbols / outline

---

## Phase 1: Diagnostics

### 1.1 Buffer mapping in LspRegistry

Add `Uri → WeakEntity<Buffer>` mapping to track open documents:

```rust
struct ActiveServer {
    server: Arc<LanguageServer>,
    open_documents: HashMap<lsp::Uri, i32>,
    open_buffers: HashMap<lsp::Uri, WeakEntity<Buffer>>,  // NEW
    sync_kind: lsp::TextDocumentSyncKind,
}
```

Update `did_open` to store buffer reference, `did_close` to remove it.

### 1.2 Subscribe to publishDiagnostics

Register handler after server initialization (only if server advertises `diagnosticProvider`):

```rust
// In LspRegistry, after server initialization:
if capabilities.diagnostic_provider.is_some() {
    server.on_notification::<lsp::notification::PublishDiagnostics, _>({
        let servers = servers.clone();
        let server_id = server.server_id();
        move |params, cx| {
            apply_diagnostics_to_buffer(&servers, server_id, params, cx);
        }
    });
}
```

### 1.3 Convert to DiagnosticSet and apply immediately

Follow Zed's patterns from `crates/language/src/diagnostic_set.rs` and `crates/project/src/lsp_store.rs`:

```rust
fn apply_diagnostics_to_buffer(
    servers: &Arc<Mutex<HashMap<ServerKey, ActiveServer>>>,
    server_id: LanguageServerId,
    params: lsp::PublishDiagnosticsParams,
    cx: &mut App,
) {
    let servers = servers.lock();
    // Find the buffer for this URI across all active servers
    for active in servers.values() {
        if let Some(buffer) = active.open_buffers.get(&params.uri).and_then(|w| w.upgrade()) {
            buffer.update(cx, |buffer, cx| {
                // Convert LSP diagnostics to DiagnosticSet using range_from_lsp
                let diagnostic_set = DiagnosticSet::from_sorted_entries(
                    params.diagnostics.iter().filter_map(|d| {
                        let range = range_from_lsp(d.range);  // Use Zed's conversion
                        Some(DiagnosticEntry {
                            range,
                            diagnostic: Diagnostic {
                                severity: d.severity.map(convert_severity).unwrap_or(DiagnosticSeverity::ERROR),
                                message: d.message.clone(),
                                code: d.code.as_ref().map(|c| match c {
                                    lsp::NumberOrString::Number(n) => n.to_string(),
                                    lsp::NumberOrString::String(s) => s.clone(),
                                }),
                                source: d.source.clone(),
                                ..Default::default()
                            },
                        })
                    }),
                    buffer,
                );
                buffer.update_diagnostics(server_id, diagnostic_set, cx);
            });
            break;
        }
    }
}
```

### 1.4 Clear diagnostics on didClose

When `did_close` is called, the buffer is removed from `open_buffers`. The server typically sends empty diagnostics, but we should also handle cleanup explicitly.

### 1.5 Display diagnostics in editor

The editor already handles diagnostics if the buffer has them:
- Squiggly underlines appear automatically
- Hover shows diagnostic message
- Diagnostic navigation (]d, [d in vim mode) works

### 1.6 Files to modify

- `crates/z/src/lsp/registry.rs` - Add buffer mapping, diagnostics subscription, apply logic

---

## Phase 2: Cross-File Go-to-Definition

### 2.1 Approach: Callback to ZWindow

Don't create ephemeral unmanaged buffers - they leak state and won't integrate with navigation.
Instead, when the target is a different file:

1. Return same-file locations as `LocationLink` (current behavior)
2. For cross-file locations, invoke a callback to open the target file in ZWindow
3. After file is open, navigate to the target range

### 2.2 Add navigation callback

LspAdapter needs a way to request cross-file navigation. Options:

**Option A**: Pass a callback when creating LspAdapter
```rust
pub struct LspAdapter {
    server: Arc<LanguageServer>,
    file_path: PathBuf,
    file_uri: lsp::Uri,
    open_file_callback: Option<Box<dyn Fn(PathBuf, Range<text::Anchor>)>>,
}
```

**Option B**: Return a different result type that ZWindow interprets
```rust
pub enum DefinitionResult {
    SameFile(Vec<LocationLink>),
    CrossFile { path: PathBuf, range: lsp::Range },
}
```

For v4 MVP, **Option B** is cleaner - let ZWindow decide how to handle cross-file navigation using its existing `open_file` method.

### 2.3 Implementation

```rust
fn definitions(...) -> Option<Task<Result<Option<DefinitionResult>>>> {
    // ... existing request code ...
    
    // Partition results by same-file vs cross-file
    let (same_file, cross_file): (Vec<_>, Vec<_>) = lsp_locations
        .into_iter()
        .partition(|loc| loc.uri == uri);
    
    if !same_file.is_empty() {
        // Return same-file LocationLinks as before
        return Ok(Some(DefinitionResult::SameFile(links)));
    }
    
    if let Some(loc) = cross_file.first() {
        if let Ok(path) = loc.uri.to_file_path() {
            return Ok(Some(DefinitionResult::CrossFile { 
                path, 
                range: loc.range 
            }));
        }
    }
    
    Ok(None)
}
```

### 2.4 ZWindow handles CrossFile

```rust
// In ZWindow, after calling definitions():
match result {
    DefinitionResult::SameFile(links) => {
        // Editor handles navigation
    }
    DefinitionResult::CrossFile { path, range } => {
        self.open_file(path, window, cx);
        // After buffer is loaded, navigate to range
        // (may need to defer until language/LSP is ready)
    }
}
```

### 2.5 Files to modify

- `crates/z/src/lsp/adapter.rs` - Return DefinitionResult enum
- `crates/z/src/lib.rs` - Handle CrossFile in ZWindow

---

## Phase 3: Workspace Symbols

### 3.1 Registry-level API (not per-file)

Workspace symbols is a **workspace-root capability**, not per-file. It belongs on `LspRegistry`:

```rust
impl LspRegistry {
    pub fn workspace_symbols(
        &self,
        query: &str,
        cx: &App,
    ) -> Task<Result<Vec<WorkspaceSymbol>>> {
        // Find a server that supports workspace symbols
        let server = self.find_capable_server(|caps| {
            caps.workspace_symbol_provider.is_some()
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
                .request::<lsp::request::WorkspaceSymbol>(params)
                .await
                .into_response()?;
            
            Ok(convert_workspace_symbols(response))
        })
    }
    
    fn find_capable_server<F>(&self, predicate: F) -> Option<Arc<LanguageServer>>
    where
        F: Fn(&lsp::ServerCapabilities) -> bool,
    {
        let servers = self.servers.lock();
        servers.values()
            .find(|active| predicate(active.server.capabilities()))
            .map(|active| active.server.clone())
    }
}
```

### 3.2 Capabilities gating

Only enable workspace symbols UI when at least one server advertises `workspaceSymbolProvider`:

```rust
impl LspRegistry {
    pub fn supports_workspace_symbols(&self) -> bool {
        self.find_capable_server(|caps| caps.workspace_symbol_provider.is_some()).is_some()
    }
}
```

### 3.3 UI for symbol search

Reuse FileFinder pattern - a picker with fuzzy search:

```rust
pub struct SymbolFinder {
    query: String,
    symbols: Vec<WorkspaceSymbol>,
    selected_index: usize,
    lsp_registry: LspRegistry,
    on_select: Box<dyn Fn(WorkspaceSymbol, &mut Window, &mut App)>,
}
```

### 3.4 Files to modify

- `crates/z/src/lsp/registry.rs` - Add workspace_symbols, find_capable_server
- `crates/z/src/symbol_finder.rs` (new) - UI component
- `crates/z/src/lib.rs` - Wire up action (e.g., Cmd+Shift+O)

---

## Phase 4: Basic Code Actions

### 4.1 Not on SemanticsProvider

`SemanticsProvider` trait in z's current integration doesn't expose `code_actions` methods. 
Options:
1. **Direct LSP calls with UI actions** - Add actions that call LSP directly
2. **Extend SemanticsProvider** - Add code_actions to the trait (larger change)

For v4 MVP, **Option 1** is simpler.

### 4.2 Direct code actions via LspAdapter

Add methods to LspAdapter (not trait) for code actions:

```rust
impl LspAdapter {
    pub fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<Anchor>,
        cx: &App,
    ) -> Task<Result<Vec<lsp::CodeAction>>> {
        // Only if server advertises codeActionProvider
        if self.server.capabilities().code_action_provider.is_none() {
            return Task::ready(Ok(vec![]));
        }
        
        // Request codeAction from server
        // Return list of available actions
    }
    
    pub fn apply_code_action(
        &self,
        action: lsp::CodeAction,
        cx: &App,
    ) -> Task<Result<()>> {
        // 1. Resolve action if needed (call codeAction/resolve)
        // 2. Apply WorkspaceEdit to buffer(s)
    }
}
```

### 4.3 UI integration

Add a command/action that:
1. Gets code actions for current cursor/selection
2. Shows a picker with available actions
3. Applies selected action

```rust
actions!(z, [ShowCodeActions]);

// In ZWindow:
fn show_code_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let range = self.editor.read(cx).selections.range();
    let actions = self.lsp_adapter.code_actions(&self.buffer, range, cx);
    // Show picker, apply on select
}
```

### 4.4 Capabilities gating

Only show code actions UI when server advertises `codeActionProvider`.

### 4.5 Files to modify

- `crates/z/src/lsp/adapter.rs` - Add code_actions, apply_code_action methods
- `crates/z/src/lib.rs` - Add ShowCodeActions action and UI

---

## Capabilities Gating (All Phases)

Each feature must check server capabilities before enabling:

| Feature | Capability Check |
|---------|-----------------|
| Diagnostics | `diagnostic_provider.is_some()` or relies on `publishDiagnostics` notification |
| Go-to-definition | `definition_provider.is_some()` |
| Workspace symbols | `workspace_symbol_provider.is_some()` |
| Code actions | `code_action_provider.is_some()` |

When a capability is not supported:
- Don't register notification handlers
- Return empty results from queries
- Disable or hide related UI elements

---

## Implementation Order

1. **Phase 1** (2 hours) - Diagnostics (highest user-visible impact)
2. **Phase 2** (1 hour) - Cross-file go-to-definition
3. **Phase 3** (1.5 hours) - Workspace symbols
4. **Phase 4** (1.5 hours) - Basic code actions

Total: ~6 hours of focused work

---

## Success Criteria

After v4:
- [ ] Diagnostics appear as squiggly underlines in editor
- [ ] Diagnostic messages shown on hover
- [ ] Go-to-definition works for symbols in other files
- [ ] Workspace symbol search available (Cmd+T or similar)
- [ ] Basic code actions (quick fixes) work

---

## What Remains for v5

- **Rename**: Multi-file edits with preview UI
- **References**: Find all references across project  
- **Incremental sync**: Requires buffer edit range exposure
- **Document symbols**: Outline/breadcrumbs
- **Signature help**: Parameter hints while typing
- **Formatting**: Format document/selection
- **Multiple LSP servers**: Support for multiple servers per file (e.g., TypeScript + ESLint)

---

## Testing Strategy

For v4, focus on:
1. Unit tests for DiagnosticsStore
2. Integration test: diagnostics appear when server publishes
3. Test cross-file go-to-definition with mock responses
4. Test workspace symbol search with mock responses

---

## References

- [LSP Diagnostics](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_publishDiagnostics)
- [LSP Code Actions](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_codeAction)
- [LSP Workspace Symbols](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#workspace_symbol)
- `crates/project/src/lsp_store.rs` - How Zed handles diagnostics
- `crates/editor/src/editor.rs` - How editor displays diagnostics
