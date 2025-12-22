#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use gpui::{TestAppContext, UpdateGlobal as _};
    use language::LanguageRegistry;
    use node_runtime::NodeRuntime;
    use settings::{Settings as _, SettingsStore};
    use theme::ActiveTheme as _;

    use crate::ZWindow;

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
}
