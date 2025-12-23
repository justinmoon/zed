#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use editor::{CompletionProvider, SelectionEffects};
    use editor::actions::GoToDefinition;
    use gpui::{TestAppContext, UpdateGlobal as _, VisualContext};
    use language::{LanguageRegistry, Point};
    use multi_buffer::ToPoint as _;
    use node_runtime::NodeRuntime;
    use settings::{Settings as _, SettingsStore};
    use theme::ActiveTheme as _;

    use crate::{lsp::LspAdapter, ZWindow};

    fn init_test(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
            release_channel::init(semver::Version::new(0, 0, 0), cx);
            theme::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            vim::init(cx);
        });
    }

    fn create_test_language_registry(cx: &mut gpui::TestAppContext) -> Arc<LanguageRegistry> {
        cx.update(|cx| {
            let languages = Arc::new(LanguageRegistry::new(cx.background_executor().clone()));
            let fs = Arc::new(fs::RealFs::new(None, cx.background_executor().clone()));
            let node_runtime = NodeRuntime::unavailable();
            languages::init(languages.clone(), fs, node_runtime, cx);
            languages.set_theme(cx.theme().clone());
            languages
        })
    }

    #[gpui::test]
    async fn test_wasmtime_engine_initialization(cx: &mut TestAppContext) {
        // This test attempts to reproduce the SIGILL crash that happens at runtime
        // when opening a file with syntax highlighting (e.g., .rs files).
        //
        // The crash occurs in cranelift_codegen during wasmtime Engine initialization
        // when tree-sitter tries to parse with WASM support enabled.
        //
        // Runtime crash trace:
        //   syntax_map::parse_text -> WasmStore::new -> wasmtime_module_new
        //   -> cranelift_codegen -> SIGILL
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let rust_code = "fn main() {}";

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.rs"),
                    rust_code.to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        // Wait for language detection AND syntax parsing in background
        // The crash at runtime happens during background parsing
        cx.run_until_parked();

        // Give more time for background tasks that might trigger WASM init
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                let language = buffer.language();
                assert!(language.is_some(), "Language should be detected");
                let grammar = language.as_ref().and_then(|l| l.grammar());
                assert!(grammar.is_some(), "Grammar should be loaded");
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_buffer_creation(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let window = cx.add_window(|window, cx| {
            ZWindow::new(
                PathBuf::from("/tmp/test.txt"),
                "Hello, World!".to_string(),
                languages,
                window,
                cx,
            )
        });

        window
            .update(cx, |z_window, _window, cx| {
                let text = z_window
                    .buffer
                    .read(cx)
                    .text_snapshot()
                    .as_rope()
                    .to_string();
                assert_eq!(text, "Hello, World!");
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_syntax_highlighting_rust(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let rust_code = r#"fn main() {
    let x = 42;
    println!("Hello, {}", x);
}"#;

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.rs"),
                    rust_code.to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        // Wait for async language detection to complete
        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                let language = buffer.language();
                assert!(
                    language.is_some(),
                    "Language should be detected for .rs file"
                );
                assert_eq!(language.unwrap().name().as_ref(), "Rust");
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_syntax_highlighting_produces_colored_chunks(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let rust_code = "fn main() {}";

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.rs"),
                    rust_code.to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        // Wait for async language detection AND parsing to complete
        cx.run_until_parked();

        // Check that language was detected
        let lang_name = window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                buffer.language().map(|l| l.name().to_string())
            })
            .unwrap();

        assert_eq!(lang_name, Some("Rust".to_string()));

        // Now check if the buffer has been parsed by looking at whether
        // there's a grammar associated with the language
        let has_grammar = window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                buffer
                    .language()
                    .map(|l| l.grammar().is_some())
                    .unwrap_or(false)
            })
            .unwrap();

        assert!(
            has_grammar,
            "Language should have a grammar for syntax highlighting"
        );
    }

    #[gpui::test]
    async fn test_syntax_highlighting_python(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let python_code = r#"def hello():
    print("Hello, World!")

if __name__ == "__main__":
    hello()
"#;

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.py"),
                    python_code.to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                let language = buffer.language();
                assert!(
                    language.is_some(),
                    "Language should be detected for .py file"
                );
                assert_eq!(language.unwrap().name().as_ref(), "Python");
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_syntax_highlighting_typescript(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let ts_code = r#"function greet(name: string): void {
    console.log(`Hello, ${name}!`);
}

greet("World");
"#;

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.ts"),
                    ts_code.to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                let language = buffer.language();
                assert!(
                    language.is_some(),
                    "Language should be detected for .ts file"
                );
                assert_eq!(language.unwrap().name().as_ref(), "TypeScript");
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_vim_mode_enabled(cx: &mut TestAppContext) {
        init_test(cx);

        // Enable vim mode
        cx.update(|cx| {
            settings::SettingsStore::update_global(cx, |store: &mut SettingsStore, cx| {
                store.set_user_settings(r#"{"vim_mode": true}"#, cx).ok();
            });
        });

        let languages = create_test_language_registry(cx);

        let _window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.txt"),
                    "Hello".to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        cx.run_until_parked();

        // Verify vim mode is enabled
        cx.update(|cx| {
            let vim_enabled = vim_mode_setting::VimModeSetting::get_global(cx).0;
            assert!(vim_enabled, "Vim mode should be enabled");
        });
    }

    #[gpui::test]
    async fn test_open_file_switches_buffer(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/test.txt"),
                    "Initial content".to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        // Create a temp file to open
        std::fs::write("/tmp/test_open.rs", "fn foo() {}").unwrap();

        window
            .update(cx, |z_window, window, cx| {
                z_window.open_file(PathBuf::from("/tmp/test_open.rs"), window, cx);
            })
            .unwrap();

        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let text = z_window
                    .buffer
                    .read(cx)
                    .text_snapshot()
                    .as_rope()
                    .to_string();
                assert_eq!(text, "fn foo() {}");
                assert_eq!(z_window.path, PathBuf::from("/tmp/test_open.rs"));

                // Check language was detected
                let language = z_window.buffer.read(cx).language();
                assert!(
                    language.is_some(),
                    "Language should be detected after open_file"
                );
                assert_eq!(language.unwrap().name().as_ref(), "Rust");
            })
            .unwrap();

        // Cleanup
        std::fs::remove_file("/tmp/test_open.rs").ok();
    }

    #[gpui::test]
    async fn test_plain_text_no_extension(cx: &mut TestAppContext) {
        init_test(cx);
        let languages = create_test_language_registry(cx);

        let window = cx.add_window({
            let languages = languages.clone();
            |window, cx| {
                ZWindow::new(
                    PathBuf::from("/tmp/noextension"),
                    "Some plain text".to_string(),
                    languages,
                    window,
                    cx,
                )
            }
        });

        cx.run_until_parked();

        window
            .update(cx, |z_window, _window, cx| {
                let buffer = z_window.buffer.read(cx);
                // Files without extension should have no specific language or plain text
                let language = buffer.language();
                // Language might be None or Plain Text - both are acceptable
                if let Some(lang) = language {
                    // If a language is set, it should be something generic
                    let lang_name = lang.name();
                    let name: &str = lang_name.as_ref();
                    assert!(
                        name == "Plain Text" || name == "Text",
                        "Unknown extension should get Plain Text or no language, got: {}",
                        name
                    );
                }
            })
            .unwrap();
    }

    #[gpui::test]
    async fn test_lsp_adapter_creation_with_fake_server(cx: &mut TestAppContext) {
        init_test(cx);

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                completion_provider: Some(lsp::CompletionOptions::default()),
                hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));
        assert!(adapter.show_snippets(), "Adapter should support snippets");

        fake_server.set_request_handler::<lsp::request::Completion, _, _>(
            |_params, _cx| async move {
                Ok(Some(lsp::CompletionResponse::Array(vec![
                    lsp::CompletionItem {
                        label: "test_completion".to_string(),
                        kind: Some(lsp::CompletionItemKind::FUNCTION),
                        insert_text: Some("test_completion()".to_string()),
                        ..Default::default()
                    },
                ])))
            },
        );

        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_lsp_hover_with_fake_server(cx: &mut TestAppContext) {
        use editor::SemanticsProvider;
        use gpui::AppContext as _;

        init_test(cx);

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

        fake_server.set_request_handler::<lsp::request::HoverRequest, _, _>(
            |params, _cx| async move {
                assert_eq!(params.text_document_position_params.position.line, 0);
                assert_eq!(params.text_document_position_params.position.character, 3);

                Ok(Some(lsp::Hover {
                    contents: lsp::HoverContents::Markup(lsp::MarkupContent {
                        kind: lsp::MarkupKind::Markdown,
                        value: "**fn main**\nEntry point".to_string(),
                    }),
                    range: None,
                }))
            },
        );

        let buffer = cx.new(|cx| language::Buffer::local("fn main() {}", cx));

        let hover_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(3);
            adapter.hover(&buffer, anchor, cx)
        });

        let hover_result = hover_task.unwrap().await;
        assert!(hover_result.is_some(), "Should receive hover response");

        let hovers = hover_result.unwrap();
        assert_eq!(hovers.len(), 1);
        assert_eq!(hovers[0].contents.len(), 1);
        assert_eq!(hovers[0].contents[0].text, "**fn main**\nEntry point");

        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_lsp_server_capabilities(cx: &mut TestAppContext) {
        init_test(cx);

        let (server, _fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                completion_provider: Some(lsp::CompletionOptions {
                    trigger_characters: Some(vec![".".to_string()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let _adapter = LspAdapter::new(server.clone(), PathBuf::from("/tmp/test.rs"));

        let capabilities = server.capabilities();
        assert!(
            capabilities.completion_provider.is_some(),
            "Server should advertise completion support"
        );

        let trigger_chars = capabilities
            .completion_provider
            .as_ref()
            .and_then(|p| p.trigger_characters.as_ref());
        assert!(
            trigger_chars.is_some_and(|chars| chars.contains(&".".to_string())),
            "Server should have '.' as a trigger character"
        );

        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_lsp_document_highlights(cx: &mut TestAppContext) {
        use editor::SemanticsProvider;
        use gpui::AppContext as _;

        init_test(cx);

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                document_highlight_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

        fake_server.set_request_handler::<lsp::request::DocumentHighlightRequest, _, _>(
            |_params, _cx| async move {
                Ok(Some(vec![
                    lsp::DocumentHighlight {
                        range: lsp::Range {
                            start: lsp::Position { line: 0, character: 4 },
                            end: lsp::Position { line: 0, character: 8 },
                        },
                        kind: Some(lsp::DocumentHighlightKind::WRITE),
                    },
                    lsp::DocumentHighlight {
                        range: lsp::Range {
                            start: lsp::Position { line: 1, character: 4 },
                            end: lsp::Position { line: 1, character: 8 },
                        },
                        kind: Some(lsp::DocumentHighlightKind::READ),
                    },
                ]))
            },
        );

        let buffer = cx.new(|cx| language::Buffer::local("let main = 1;\nlet main = main;", cx));

        let highlights_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(5);
            adapter.document_highlights(&buffer, anchor, cx)
        });

        let highlights = highlights_task.unwrap().await.unwrap();
        assert_eq!(highlights.len(), 2, "Should receive 2 highlights");

        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_lsp_go_to_definition_same_file(cx: &mut TestAppContext) {
        use editor::{GotoDefinitionKind, SemanticsProvider};
        use gpui::AppContext as _;

        init_test(cx);

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

        fake_server.set_request_handler::<lsp::request::GotoDefinition, _, _>(
            |_params, _cx| async move {
                Ok(Some(lsp::GotoDefinitionResponse::Scalar(lsp::Location {
                    uri: lsp::Uri::from_file_path("/tmp/test.rs").unwrap(),
                    range: lsp::Range {
                        start: lsp::Position { line: 0, character: 0 },
                        end: lsp::Position { line: 0, character: 7 },
                    },
                })))
            },
        );

        let buffer = cx.new(|cx| language::Buffer::local("fn main() {}\nmain();", cx));

        let def_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(15);
            adapter.definitions(&buffer, anchor, GotoDefinitionKind::Symbol, cx)
        });

        let definitions = def_task.unwrap().await.unwrap();
        assert!(definitions.is_some(), "Should receive definition response");
        let links = definitions.unwrap();
        assert_eq!(links.len(), 1, "Should receive 1 definition");

        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_sync_kind_detection(cx: &mut TestAppContext) {
        init_test(cx);

        let (server, _fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                text_document_sync: Some(lsp::TextDocumentSyncCapability::Kind(
                    lsp::TextDocumentSyncKind::NONE,
                )),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });

        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let capabilities = server.capabilities();
        let sync_kind = capabilities
            .text_document_sync
            .as_ref()
            .and_then(|sync| match sync {
                lsp::TextDocumentSyncCapability::Kind(kind) => Some(*kind),
                lsp::TextDocumentSyncCapability::Options(opts) => opts.change,
            });

        assert_eq!(
            sync_kind,
            Some(lsp::TextDocumentSyncKind::NONE),
            "Server should report sync_kind NONE - registry will skip didChange for this"
        );

        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_go_to_definition_cross_file(cx: &mut TestAppContext) {
        use editor::{GotoDefinitionKind, SemanticsProvider};
        use gpui::AppContext as _;

        init_test(cx);

        // Create a temp file for the cross-file target
        let target_path = std::env::temp_dir().join("test_cross_file_target.rs");
        std::fs::write(&target_path, "pub fn target_function() {}\n").unwrap();

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, PathBuf::from("/tmp/test.rs"));

        // Return a cross-file location
        let target_uri = lsp::Uri::from_file_path(&target_path).unwrap();
        fake_server.set_request_handler::<lsp::request::GotoDefinition, _, _>({
            let target_uri = target_uri.clone();
            move |_params, _cx| {
                let target_uri = target_uri.clone();
                async move {
                    Ok(Some(lsp::GotoDefinitionResponse::Scalar(lsp::Location {
                        uri: target_uri,
                        range: lsp::Range {
                            start: lsp::Position { line: 0, character: 7 },
                            end: lsp::Position { line: 0, character: 22 },
                        },
                    })))
                }
            }
        });

        let buffer = cx.new(|cx| language::Buffer::local("target_function();\n", cx));

        let def_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(5);
            adapter.definitions(&buffer, anchor, GotoDefinitionKind::Symbol, cx)
        });

        let definitions = def_task.unwrap().await.unwrap();
        assert!(definitions.is_some(), "Should receive definition response for cross-file");
        let links = definitions.unwrap();
        assert_eq!(links.len(), 1, "Should receive 1 cross-file definition");

        // Verify the target buffer was created with the right content
        cx.update(|cx| {
            let target_buffer = &links[0].target.buffer;
            let content = target_buffer.read(cx).text();
            assert!(content.contains("target_function"), "Target buffer should contain the function");
        });

        // Cleanup
        std::fs::remove_file(&target_path).ok();
        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_go_to_definition_cross_file_import_symbol(cx: &mut TestAppContext) {
        use editor::{GotoDefinitionKind, SemanticsProvider};
        use gpui::AppContext as _;

        init_test(cx);

        // Simulate main.rs importing from lib.rs
        // Create temp files to simulate the project structure
        let temp_dir = std::env::temp_dir().join("z_test_project");
        std::fs::create_dir_all(&temp_dir).unwrap();

        let lib_path = temp_dir.join("lib.rs");
        let main_path = temp_dir.join("main.rs");

        std::fs::write(&lib_path, "pub fn create_language_registry() {}\n").unwrap();
        std::fs::write(&main_path, "use z::create_language_registry;\n").unwrap();

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("rust-analyzer"),
                arguments: vec![],
                env: None,
            },
            "rust-analyzer".to_string(),
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        // Create adapter for main.rs
        let adapter = LspAdapter::new(server, main_path.clone());

        // Simulate rust-analyzer returning a LocationLink to lib.rs
        // This is what rust-analyzer actually returns for go-to-definition on imports
        let lib_uri = lsp::Uri::from_file_path(&lib_path).unwrap();
        fake_server.set_request_handler::<lsp::request::GotoDefinition, _, _>({
            let lib_uri = lib_uri.clone();
            move |params, _cx| {
                let lib_uri = lib_uri.clone();
                async move {
                    // Log what we received to debug
                    eprintln!(
                        "GotoDefinition request received for position: {:?}",
                        params.text_document_position_params.position
                    );

                    // Return a Link response (what rust-analyzer actually sends)
                    Ok(Some(lsp::GotoDefinitionResponse::Link(vec![
                        lsp::LocationLink {
                            origin_selection_range: Some(lsp::Range {
                                start: lsp::Position { line: 0, character: 5 },
                                end: lsp::Position { line: 0, character: 29 },
                            }),
                            target_uri: lib_uri,
                            target_range: lsp::Range {
                                start: lsp::Position { line: 0, character: 0 },
                                end: lsp::Position { line: 0, character: 38 },
                            },
                            target_selection_range: lsp::Range {
                                start: lsp::Position { line: 0, character: 7 },
                                end: lsp::Position { line: 0, character: 31 },
                            },
                        },
                    ])))
                }
            }
        });

        // Create buffer with main.rs content
        let buffer = cx.new(|cx| {
            language::Buffer::local("use z::create_language_registry;\n", cx)
        });

        // Position cursor on "create_language_registry" (around offset 7)
        let def_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(10); // Inside "create_language_registry"
            adapter.definitions(&buffer, anchor, GotoDefinitionKind::Symbol, cx)
        });

        let definitions = def_task.unwrap().await.unwrap();

        // This should return Some with a cross-file location
        assert!(
            definitions.is_some(),
            "Should receive definition response for cross-file import. Got None - \
             this means rust-analyzer response was lost or cross-file handling failed"
        );

        let links = definitions.unwrap();
        assert_eq!(
            links.len(),
            1,
            "Should receive exactly 1 definition for the import symbol"
        );

        // Verify the target buffer has lib.rs content
        cx.update(|cx| {
            let target_buffer = &links[0].target.buffer;
            let content = target_buffer.read(cx).text();
            assert!(
                content.contains("create_language_registry"),
                "Target buffer should contain the function definition. Got: {}",
                content
            );
        });

        // Cleanup
        std::fs::remove_dir_all(&temp_dir).ok();
        drop(fake_server);
        cx.run_until_parked();
    }

    /// This test demonstrates WHY cross-file go-to-definition doesn't work in z.
    ///
    /// The LspAdapter correctly returns LocationLinks for cross-file definitions,
    /// but the Editor's `navigate_to_hover_links` method requires a Workspace to
    /// open cross-file locations. Since z doesn't have a Workspace, the navigation
    /// silently fails and returns `Navigated::No`.
    ///
    /// The relevant code path in editor.rs (navigate_to_hover_links, ~line 17418):
    /// ```ignore
    /// } else {
    ///     // Single location case
    ///     if !split && Some(&target_buffer) == editor.buffer.read(cx).as_singleton().as_ref() {
    ///         // Same buffer: navigate within the editor (WORKS)
    ///         editor.go_to_singleton_buffer_range(range, window, cx);
    ///     } else {
    ///         // Different buffer (cross-file): requires workspace! (FAILS IN Z)
    ///         let Some(workspace) = workspace else {
    ///             return Navigated::No;  // <-- This is why nothing happens
    ///         };
    ///         // ... would open in workspace tab
    ///     }
    /// }
    /// ```
    ///
    /// FIX OPTIONS:
    /// 1. Make z use a Workspace (complex, requires significant refactoring)
    /// 2. Add a callback/hook in z for cross-file navigation that calls open_file
    /// 3. Modify navigate_to_hover_links to support workspace-less navigation
    ///    by swapping the editor's buffer instead of opening new tabs
    #[gpui::test]
    async fn test_cross_file_go_to_definition_requires_workspace(cx: &mut TestAppContext) {
        use editor::{GotoDefinitionKind, SemanticsProvider};
        use gpui::AppContext as _;

        init_test(cx);

        // Create temp files
        let temp_dir = std::env::temp_dir().join("z_test_cross_file_workspace");
        std::fs::create_dir_all(&temp_dir).unwrap();

        let lib_path = temp_dir.join("lib.rs");
        let main_path = temp_dir.join("main.rs");

        std::fs::write(&lib_path, "pub fn my_function() {}\n").unwrap();
        std::fs::write(&main_path, "use crate::my_function;\n").unwrap();

        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("rust-analyzer"),
                arguments: vec![],
                env: None,
            },
            "rust-analyzer".to_string(),
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        let adapter = LspAdapter::new(server, main_path.clone());

        // Set up handler to return cross-file location
        let lib_uri = lsp::Uri::from_file_path(&lib_path).unwrap();
        fake_server.set_request_handler::<lsp::request::GotoDefinition, _, _>({
            let lib_uri = lib_uri.clone();
            move |_params, _cx| {
                let lib_uri = lib_uri.clone();
                async move {
                    Ok(Some(lsp::GotoDefinitionResponse::Scalar(lsp::Location {
                        uri: lib_uri,
                        range: lsp::Range {
                            start: lsp::Position { line: 0, character: 7 },
                            end: lsp::Position { line: 0, character: 18 },
                        },
                    })))
                }
            }
        });

        // Create a buffer and verify the adapter returns cross-file LocationLinks
        let buffer = cx.new(|cx| language::Buffer::local("use crate::my_function;\n", cx));

        let def_task = cx.update(|cx| {
            let buffer_snapshot = buffer.read(cx);
            let anchor = buffer_snapshot.anchor_before(15); // Inside "my_function"
            adapter.definitions(&buffer, anchor, GotoDefinitionKind::Symbol, cx)
        });

        let definitions = def_task.unwrap().await.unwrap();

        // KEY FINDING: The LspAdapter correctly returns the cross-file location!
        assert!(
            definitions.is_some(),
            "LspAdapter correctly returns definitions for cross-file location"
        );
        let links = definitions.unwrap();
        assert_eq!(links.len(), 1, "Got exactly 1 cross-file definition");

        // Verify it's a DIFFERENT buffer (cross-file)
        let is_same_buffer = cx.update(|cx| {
            let target_buffer = &links[0].target.buffer;
            std::ptr::eq(
                target_buffer.read(cx) as *const _,
                buffer.read(cx) as *const _,
            )
        });
        assert!(
            !is_same_buffer,
            "Target buffer is different from source buffer (cross-file) - CORRECT"
        );

        // The problem is NOT in LspAdapter - it works correctly.
        // The problem is in Editor::navigate_to_hover_links which:
        // 1. Gets these LocationLinks with a different target buffer
        // 2. Checks if target_buffer == editor's singleton buffer (FALSE for cross-file)
        // 3. Falls into the else branch which requires a Workspace
        // 4. Returns Navigated::No when workspace is None
        //
        // In z, we create Editor without a Workspace, so cross-file navigation fails silently.

        // Cleanup
        std::fs::remove_dir_all(&temp_dir).ok();
        drop(fake_server);
        cx.run_until_parked();
    }

    /// E2E test: verifies that cross-file go-to-definition works in ZWindow.
    /// This tests the full flow: go-to-definition → navigate_to_hover_links → callback → open_file_at_point.
    ///
    /// NOTE: We use .txt files to avoid triggering real LSP servers (rust-analyzer, etc.)
    /// that could race with our fake server and overwrite the semantics provider.
    #[gpui::test]
    async fn test_zwindow_cross_file_go_to_definition_e2e(cx: &mut TestAppContext) {
        init_test(cx);

        // Create temp files with .txt extension to avoid triggering real LSP servers
        let temp_dir = std::env::temp_dir().join("z_test_e2e_cross_file");
        std::fs::create_dir_all(&temp_dir).unwrap();

        let lib_path = temp_dir.join("lib.txt");
        let main_path = temp_dir.join("main.txt");

        // lib.txt has the definition on line 2 (0-indexed: line 1)
        std::fs::write(
            &lib_path,
            "// lib\npub fn target_function() {\n    // body\n}\n",
        )
        .unwrap();
        std::fs::write(
            &main_path,
            "use crate::target_function;\n\nfn main() {\n    target_function();\n}\n",
        )
        .unwrap();

        let languages = create_test_language_registry(cx);

        // Create ZWindow with main.txt (VisualTestContext for dispatch/update)
        let (zwindow, cx) = cx.add_window_view({
            let languages = languages.clone();
            let main_content = std::fs::read_to_string(&main_path).unwrap();
            let main_path = main_path.clone();
            move |window, cx| ZWindow::new(main_path, main_content, languages, window, cx)
        });

        // Verify initial state
        let initial_path = zwindow.read_with(cx, |zwindow, _cx| zwindow.path.clone());
        assert_eq!(initial_path, main_path, "Should start with main.txt");

        // Set up fake LSP server
        let (server, fake_server) = lsp::FakeLanguageServer::new(
            lsp::LanguageServerId(0),
            lsp::LanguageServerBinary {
                path: PathBuf::from("test-language-server"),
                arguments: vec![],
                env: None,
            },
            "test-server".to_string(),
            lsp::ServerCapabilities {
                definition_provider: Some(lsp::OneOf::Left(true)),
                ..Default::default()
            },
            &mut cx.to_async(),
        );

        let init_params = cx.update(|_window, cx| server.default_initialize_params(false, cx));
        let configuration = Arc::new(lsp::DidChangeConfigurationParams {
            settings: serde_json::json!({}),
        });
        let server = cx
            .update(|_window, cx| server.initialize(init_params, configuration, cx))
            .await
            .expect("server should initialize");

        // Set up handler to return cross-file location pointing to lib.txt line 2
        let lib_uri = lsp::Uri::from_file_path(&lib_path).unwrap();
        fake_server.set_request_handler::<lsp::request::GotoDefinition, _, _>({
            let lib_uri = lib_uri.clone();
            move |_params, _cx| {
                let lib_uri = lib_uri.clone();
                async move {
                    Ok(Some(lsp::GotoDefinitionResponse::Scalar(lsp::Location {
                        uri: lib_uri,
                        range: lsp::Range {
                            start: lsp::Position {
                                line: 1,
                                character: 7,
                            }, // "target_function"
                            end: lsp::Position {
                                line: 1,
                                character: 22,
                            },
                        },
                    })))
                }
            }
        });

        // Create adapter and set it as semantics provider
        let adapter = std::rc::Rc::new(LspAdapter::new(server, main_path.clone()));
        zwindow.update(cx, |zwindow, cx| {
            zwindow.editor.update(cx, |editor: &mut editor::Editor, _cx| {
                editor.set_semantics_provider(Some(adapter.clone()));
            });
        });

        // Place the cursor on target_function in main.txt
        cx.update_window_entity(&zwindow, |zwindow, window, cx| {
            zwindow.editor.update(cx, |editor, cx| {
                let anchor = {
                    let snapshot = editor.buffer().read(cx).read(cx);
                    snapshot.anchor_before(Point::new(3, 4)) // "target_function"
                };
                editor.change_selections(SelectionEffects::default(), window, cx, |selections| {
                    selections.select_ranges([anchor..anchor]);
                });
            });
        });

        // Trigger go-to-definition through the editor action handler
        let navigation_task = cx.update_window_entity(&zwindow, |zwindow, window, cx| {
            zwindow.editor.update(cx, |editor, cx| {
                editor.go_to_definition(&GoToDefinition, window, cx)
            })
        });

        let navigated = navigation_task.await.unwrap();
        assert_eq!(navigated, editor::Navigated::Yes);
        cx.run_until_parked();

        let new_path = zwindow.read_with(cx, |zwindow, _cx| zwindow.path.clone());
        assert_eq!(new_path, lib_path, "Should navigate to lib.txt");

        let cursor_point = zwindow.read_with(cx, |zwindow, cx| {
            let editor = zwindow.editor.read(cx);
            let snapshot = editor.buffer().read(cx).read(cx);
            let anchor = editor.selections.newest_anchor().head();
            anchor.to_point(&snapshot)
        });
        assert_eq!(cursor_point.row, 1, "Cursor should be on lib.txt line 2");

        // Cleanup
        std::fs::remove_dir_all(&temp_dir).ok();
        drop(fake_server);
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_diagnostics_with_out_of_bounds_range(cx: &mut TestAppContext) {
        use gpui::AppContext as _;
        use language::DiagnosticSeverity;

        init_test(cx);

        let buffer = cx.new(|cx| language::Buffer::local("fn main() {}\n", cx));

        // Simulate diagnostics with out-of-bounds columns (column 100 on a short line)
        let diagnostics = [lsp::Diagnostic {
            range: lsp::Range {
                start: lsp::Position { line: 0, character: 0 },
                end: lsp::Position { line: 0, character: 100 }, // Way past end of line
            },
            severity: Some(lsp::DiagnosticSeverity::ERROR),
            message: "Test error".to_string(),
            ..Default::default()
        }];

        let server_id = lsp::LanguageServerId(1);

        // Apply diagnostics - this should not panic even with out-of-bounds range
        cx.update(|cx| {
            buffer.update(cx, |buffer: &mut language::Buffer, cx| {
                let mut group_id = 0;
                let entries: Vec<language::DiagnosticEntry<language::PointUtf16>> = diagnostics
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

                        language::DiagnosticEntry {
                            range: start..end,
                            diagnostic: language::Diagnostic {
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

                let diagnostic_set = language::DiagnosticSet::new(entries, buffer);
                buffer.update_diagnostics(server_id, diagnostic_set, cx);
            });
        });

        // Verify diagnostics were applied
        cx.update(|cx| {
            let buffer = buffer.read(cx);
            let snapshot = buffer.snapshot();
            let diagnostics: Vec<_> = snapshot
                .diagnostics_in_range::<usize, usize>(0..snapshot.len(), false)
                .collect();

            assert_eq!(diagnostics.len(), 1, "Should have 1 diagnostic");
            assert_eq!(diagnostics[0].diagnostic.message, "Test error");
            assert_eq!(diagnostics[0].diagnostic.severity, DiagnosticSeverity::ERROR);

            // The end position should be clipped to the actual line length
            let end_offset = diagnostics[0].range.end;
            assert!(end_offset <= snapshot.len(), "End should be clipped to buffer length");
        });

        cx.run_until_parked();
    }
}
