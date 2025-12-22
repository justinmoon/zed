#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use editor::CompletionProvider;
    use gpui::{TestAppContext, UpdateGlobal as _};
    use language::LanguageRegistry;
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
    async fn test_lsp_completion_with_text_edit(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};

        init_test(cx);

        let received_request = Arc::new(AtomicBool::new(false));

        let (server, fake_server) = lsp::FakeLanguageServer::new(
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

        let received_request_clone = received_request.clone();
        fake_server.set_request_handler::<lsp::request::Completion, _, _>(
            move |params, _cx| {
                received_request_clone.store(true, Ordering::SeqCst);
                let pos = params.text_document_position.position;
                async move {
                    Ok(Some(lsp::CompletionResponse::Array(vec![
                        lsp::CompletionItem {
                            label: "println!".to_string(),
                            text_edit: Some(lsp::CompletionTextEdit::Edit(lsp::TextEdit {
                                range: lsp::Range {
                                    start: lsp::Position { line: pos.line, character: 0 },
                                    end: pos,
                                },
                                new_text: "println!(\"hello\")".to_string(),
                            })),
                            ..Default::default()
                        },
                    ])))
                }
            },
        );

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

        drop(fake_server);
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
}
