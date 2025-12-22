# LSP Implementation v3: Correctness and Testing

## What v2 Accomplished

v2 fixed the core architecture:
- ✅ Server spawning and caching in LspRegistry
- ✅ Document lifecycle (did_open, did_change, did_close, did_save)
- ✅ Completion provider wired to editor
- ✅ Hover and document highlights working
- ✅ Async server initialization with proper window context

**Completions now work!** But there are correctness gaps and the tests don't verify integration.

---

## v3 Goals

**Theme**: Make it correct and prove it works.

1. **Fix completion correctness** - Handle all LSP completion variants properly
2. **Add go-to-definition** - Essential for code navigation
3. **Sync kind negotiation** - Use incremental sync when server supports it
4. **Real integration tests** - Actually call the adapter and verify behavior

**Explicitly deferred to v4**:
- Diagnostics subscription (requires more editor integration)
- Rename (complex, multi-file)
- Workspace folders / multi-root

---

## Phase 1: Completion Correctness

### 1.1 Fix InsertAndReplace handling

Currently we only use the `insert` range for `InsertAndReplace`. Per LSP spec, we should:
- Use `insert` range when inserting (no text after cursor)
- Use `replace` range when replacing (text after cursor that should be replaced)

```rust
lsp::CompletionTextEdit::InsertAndReplace(edit) => {
    // For now, use replace range (more intuitive behavior)
    // A more sophisticated approach would check cursor context
    let range = edit.replace; // Changed from edit.insert
    // ... convert to anchors
}
```

### 1.2 Set insert_range in CompletionSource

The `CompletionSource::Lsp.insert_range` is never set but editor may use it:

```rust
Completion {
    replace_range,
    new_text,
    source: CompletionSource::Lsp {
        insert_range: Some(insert_range), // Add this
        server_id,
        lsp_completion: Box::new(item),
        lsp_defaults: None,
        resolved: false,
    },
    // ...
}
```

### 1.3 Handle insertTextFormat (snippets)

LSP completions can be plain text or snippets. We pass through but should set:

```rust
insert_text_mode: match item.insert_text_format {
    Some(lsp::InsertTextFormat::SNIPPET) => Some(language::InsertTextMode::Snippet),
    _ => None,
},
```

### 1.4 Files to modify

- `crates/z/src/lsp/adapter.rs` - Fix extract_completion_edit, set insert_range and insert_text_mode

---

## Phase 2: Go-to-Definition

### 2.1 Implement definitions()

Currently returns `None`. Implement:

```rust
fn definitions(
    &self,
    buffer: &Entity<Buffer>,
    position: Anchor,
    kind: GotoDefinitionKind,
    cx: &mut App,
) -> Option<Task<Result<Option<Vec<LocationLink>>>>> {
    let lsp_position = self.anchor_to_lsp_position(position, buffer.read(cx));
    let server = self.server.clone();
    let uri = self.file_uri.clone();

    Some(cx.spawn(async move |cx| {
        let request = match kind {
            GotoDefinitionKind::Symbol => lsp::request::GotoDefinition,
            GotoDefinitionKind::Type => lsp::request::GotoTypeDefinition,
            GotoDefinitionKind::Implementation => lsp::request::GotoImplementation,
        };

        let params = lsp::GotoDefinitionParams {
            text_document_position_params: lsp::TextDocumentPositionParams {
                text_document: lsp::TextDocumentIdentifier { uri },
                position: lsp_position,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };

        let response = server.request::<request>(params).await?;
        // Convert lsp::GotoDefinitionResponse to Vec<LocationLink>
        Ok(convert_definition_response(response))
    }))
}
```

### 2.2 Convert LocationLink

LSP returns `Location` or `LocationLink`. Convert to project's `LocationLink`:

```rust
fn convert_definition_response(
    response: Option<lsp::GotoDefinitionResponse>,
) -> Option<Vec<LocationLink>> {
    let response = response?;
    let links = match response {
        lsp::GotoDefinitionResponse::Scalar(loc) => {
            vec![location_to_link(loc)]
        }
        lsp::GotoDefinitionResponse::Array(locs) => {
            locs.into_iter().map(location_to_link).collect()
        }
        lsp::GotoDefinitionResponse::Link(links) => {
            links.into_iter().map(lsp_link_to_link).collect()
        }
    };
    Some(links)
}

fn location_to_link(loc: lsp::Location) -> LocationLink {
    LocationLink {
        origin: None,
        target: Location {
            buffer: ???, // Need to resolve URI to buffer
            range: lsp_range_to_anchors(loc.range),
        },
    }
}
```

### 2.3 Challenge: Opening other files

Go-to-definition may point to a different file. This requires:
1. Resolving `lsp::Uri` to a file path
2. Opening/loading that file's buffer
3. Returning a LocationLink that references it

For v3 MVP, we can:
- Only support jumping within the same file
- Log when cross-file navigation is requested
- Implement cross-file in v4

### 2.4 Files to modify

- `crates/z/src/lsp/adapter.rs` - Implement definitions()

---

## Phase 3: Sync Kind Negotiation

### 3.1 Check server capabilities

After initialization, check what sync the server supports:

```rust
fn get_sync_kind(server: &LanguageServer) -> lsp::TextDocumentSyncKind {
    server.capabilities()
        .text_document_sync
        .as_ref()
        .and_then(|sync| match sync {
            lsp::TextDocumentSyncCapability::Kind(kind) => Some(*kind),
            lsp::TextDocumentSyncCapability::Options(opts) => opts.change,
        })
        .unwrap_or(lsp::TextDocumentSyncKind::FULL)
}
```

### 3.2 Store sync kind in ActiveServer

```rust
struct ActiveServer {
    server: Arc<LanguageServer>,
    open_documents: HashMap<lsp::Uri, i32>,
    sync_kind: lsp::TextDocumentSyncKind, // Add this
}
```

### 3.3 Respect sync kind in did_change

```rust
pub fn did_change(&self, ...) {
    // ...
    match active.sync_kind {
        lsp::TextDocumentSyncKind::FULL => {
            // Current implementation: send full text
        }
        lsp::TextDocumentSyncKind::INCREMENTAL => {
            // TODO: Need edit information from buffer event
            // For now, fall back to full sync
            // Full incremental requires buffer to expose edit ranges
        }
        lsp::TextDocumentSyncKind::NONE => {
            // Server doesn't want change notifications
            return;
        }
    }
}
```

**Note**: True incremental sync requires the buffer event to include edit ranges. For v3, we can:
- Store the sync_kind
- Check for NONE (don't send changes)
- Continue using FULL even if server prefers INCREMENTAL (still correct, just less efficient)

### 3.4 Files to modify

- `crates/z/src/lsp/registry.rs` - Add sync_kind to ActiveServer, check on did_change

---

## Phase 4: Real Integration Tests

### 4.1 Test that completions() actually works

The current test sets up a handler but never calls completions:

```rust
#[gpui::test]
async fn test_lsp_completion_returns_items(cx: &mut TestAppContext) {
    init_test(cx);

    let (server, fake_server) = create_fake_server(cx, lsp::ServerCapabilities {
        completion_provider: Some(lsp::CompletionOptions::default()),
        ..Default::default()
    }).await;

    let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

    // Set up handler that tracks calls
    let request_received = Arc::new(AtomicBool::new(false));
    let request_received_clone = request_received.clone();
    fake_server.set_request_handler::<lsp::request::Completion, _, _>(
        move |params, _cx| {
            request_received_clone.store(true, Ordering::SeqCst);
            async move {
                Ok(Some(lsp::CompletionResponse::Array(vec![
                    lsp::CompletionItem {
                        label: "test_fn".to_string(),
                        text_edit: Some(lsp::CompletionTextEdit::Edit(lsp::TextEdit {
                            range: lsp::Range {
                                start: lsp::Position { line: 0, character: 0 },
                                end: lsp::Position { line: 0, character: 4 },
                            },
                            new_text: "test_fn()".to_string(),
                        })),
                        ..Default::default()
                    },
                ])))
            }
        },
    );

    let buffer = cx.new(|cx| language::Buffer::local("test", cx));
    
    // Actually call completions
    let completions_task = cx.update(|cx| {
        let (window, _) = cx.add_window(/* ... */);
        window.update(cx, |_, window, cx| {
            let position = buffer.read(cx).anchor_before(4);
            adapter.completions(
                multi_buffer::ExcerptId::default(),
                &buffer,
                position,
                lsp::CompletionContext::default(),
                window,
                /* need editor context - this is the hard part */
            )
        })
    });

    // ... await and assert
    assert!(request_received.load(Ordering::SeqCst), "Completion request should have been sent");
}
```

**Challenge**: `completions()` requires `&mut Context<Editor>`, which is hard to create in tests without a full Editor setup.

### 4.2 Simpler approach: Test the extraction logic directly

Instead of testing through CompletionProvider trait, test the internal logic:

```rust
#[test]
fn test_extract_completion_edit_with_text_edit() {
    // Create a buffer
    let buffer = Buffer::local("hello world", cx);
    
    // Create a completion item with textEdit
    let item = lsp::CompletionItem {
        label: "hello_fn".to_string(),
        text_edit: Some(lsp::CompletionTextEdit::Edit(lsp::TextEdit {
            range: lsp::Range {
                start: lsp::Position { line: 0, character: 0 },
                end: lsp::Position { line: 0, character: 5 },
            },
            new_text: "hello_fn()".to_string(),
        })),
        ..Default::default()
    };
    
    let cursor_pos = lsp::Position { line: 0, character: 5 };
    let (range, text) = extract_completion_edit(&item, cursor_pos, &buffer);
    
    // Assert the range covers "hello" (chars 0-5)
    assert_eq!(range.start.to_offset(&buffer), 0);
    assert_eq!(range.end.to_offset(&buffer), 5);
    assert_eq!(text, "hello_fn()");
}

#[test]
fn test_extract_completion_edit_fallback_to_insert_text() {
    let buffer = Buffer::local("pri", cx);
    
    // No textEdit, should use insertText at cursor
    let item = lsp::CompletionItem {
        label: "println!".to_string(),
        insert_text: Some("println!()".to_string()),
        ..Default::default()
    };
    
    let cursor_pos = lsp::Position { line: 0, character: 3 };
    let (range, text) = extract_completion_edit(&item, cursor_pos, &buffer);
    
    // Range should be cursor..cursor (insertion, not replacement)
    assert_eq!(range.start.to_offset(&buffer), 3);
    assert_eq!(range.end.to_offset(&buffer), 3);
    assert_eq!(text, "println!()");
}
```

### 4.3 Test ZWindow document lifecycle

```rust
#[gpui::test]
async fn test_zwindow_sends_did_open(cx: &mut TestAppContext) {
    // This is harder - need to intercept the actual LSP server spawn
    // Option 1: Inject a mock LspRegistry
    // Option 2: Use a real FakeLanguageServer and verify notifications
    
    // For v3, we can add logging/metrics and manually verify
    // Full integration test deferred to v4
}
```

### 4.4 Practical test improvements for v3

1. **Make `extract_completion_edit` public for testing** - Allows direct unit tests
2. **Add test for insert_text fallback** - Covers the case when textEdit is None  
3. **Verify hover response parsing** - Current test asserts content, good
4. **Verify document highlights parsing** - Current test asserts count, could check ranges

### 4.5 Files to modify

- `crates/z/src/lsp/adapter.rs` - Make `extract_completion_edit` pub(crate)
- `crates/z/src/test.rs` - Add unit tests for completion extraction logic

---

## Implementation Order

1. **Phase 4.4** (30 min) - Improve existing tests, add extraction unit tests
2. **Phase 1** (45 min) - Fix completion correctness (insert_range, InsertAndReplace, snippets)
3. **Phase 3** (30 min) - Add sync_kind tracking (even if we don't use incremental yet)
4. **Phase 2** (1 hour) - Go-to-definition (same-file only for v3)

Total: ~2.5 hours of focused work

---

## Success Criteria

After v3:
- [ ] Completions handle all textEdit variants correctly
- [ ] Completions set insert_range and insert_text_mode
- [ ] Go-to-definition works within the same file
- [ ] Sync kind is checked (NONE is respected)
- [ ] Tests for extract_completion_edit cover edge cases
- [ ] Tests actually call adapter methods and assert behavior

---

## What Remains for v4

- **Diagnostics**: Subscribe to publishDiagnostics, wire to buffer
- **Cross-file go-to-definition**: Resolve URIs, open other files
- **Rename**: Multi-file edits, preview UI
- **Incremental sync**: Need buffer edit ranges exposed
- **Full ZWindow integration test**: Verify did_open/did_change/did_close flow

---

## References

- [LSP Completion Spec](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_completion)
- [LSP TextDocumentSync](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_synchronization)
- `crates/lsp/src/lsp.rs` - Zed's LanguageServer
- `crates/editor/src/editor.rs` - How editor uses CompletionProvider
