use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui::{
    actions, div, prelude::*, App, Context, DismissEvent, Entity, Focusable as _, KeyBinding,
    SharedString, UpdateGlobal as _, Window,
};
use language::LanguageRegistry;
use node_runtime::NodeRuntime;
use parking_lot::Mutex;
use settings::{KeymapFile, SettingsStore};
use theme::ActiveTheme as _;

pub use assets::Assets;

pub mod file_finder;
pub mod leader_menu;
pub mod lsp;
pub mod test;

use lsp::{DirectLspClient, LspClient, LspClientAdapter};

use file_finder::FileFinder;
use leader_menu::{LeaderMenu, LeaderMenuItem};

actions!(z, [SaveFile, CloseWindow, OpenFileFinder, ToggleLeaderMenu]);

pub fn load_embedded_fonts(cx: &App) {
    let asset_source = cx.asset_source();
    let font_paths = asset_source.list("fonts").unwrap();
    let embedded_fonts = Mutex::new(Vec::new());
    let executor = cx.background_executor();
    executor.block(executor.scoped(|scope| {
        for font_path in &font_paths {
            if !font_path.ends_with(".ttf") {
                continue;
            }
            scope.spawn(async {
                let font_bytes = asset_source.load(font_path).unwrap().unwrap();
                embedded_fonts.lock().push(font_bytes);
            });
        }
    }));
    cx.text_system()
        .add_fonts(embedded_fonts.into_inner())
        .unwrap();
}

pub struct ZWindow {
    pub path: PathBuf,
    pub buffer: Entity<language::Buffer>,
    pub editor: Entity<editor::Editor>,
    pub languages: Arc<LanguageRegistry>,
    pub working_dir: PathBuf,
    leader_menu: Option<Entity<LeaderMenu>>,
    file_finder: Option<Entity<FileFinder>>,
    #[allow(dead_code)]
    lsp_client: Option<Arc<dyn LspClient>>,
}

impl ZWindow {
    pub fn new(
        path: PathBuf,
        initial_text: String,
        languages: Arc<LanguageRegistry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let buffer = cx.new(|cx| language::Buffer::local(initial_text, cx));

        // Set up language registry and detect language from file extension
        buffer.update(cx, |buffer, cx| {
            buffer.set_language_registry(languages.clone());

            // Detect and set language based on file extension
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                let languages_clone = languages.clone();
                let ext = ext.to_string();
                cx.spawn(async move |buffer, cx| {
                    if let Ok(lang) = languages_clone.language_for_name_or_extension(&ext).await {
                        buffer
                            .update(cx, |buf, cx| {
                                buf.set_language(Some(lang), cx);
                            })
                            .ok();
                    }
                })
                .detach();
            }
        });

        let multi_buffer = cx.new(|cx| multi_buffer::MultiBuffer::singleton(buffer.clone(), cx));
        let editor = cx.new(|cx| {
            editor::Editor::new(editor::EditorMode::full(), multi_buffer, None, window, cx)
        });
        window.focus(&editor.focus_handle(cx), cx);

        let working_dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        let lsp_client: Option<Arc<dyn LspClient>> = if std::env::var("STOA_LSP_SOCKET").is_ok() {
            None
        } else {
            Some(Arc::new(DirectLspClient::new(&working_dir, cx)))
        };

        if let Some(client) = &lsp_client {
            let adapter = Rc::new(LspClientAdapter::new(client.clone(), path.clone()));

            editor.update(cx, |editor, _| {
                editor.set_completion_provider(Some(adapter.clone()));
                editor.set_semantics_provider(Some(adapter));
            });

            let language_id = detect_language_id(&path);
            let buffer_text = buffer.read(cx).text();
            client.did_open(&path, &buffer_text, &language_id);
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

    fn toggle_leader_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leader_menu.is_some() {
            self.leader_menu = None;
            window.focus(&self.editor.focus_handle(cx), cx);
        } else {
            let weak_self = cx.entity().downgrade();
            let items = vec![LeaderMenuItem {
                key: 'f',
                label: SharedString::from("Find file"),
                action: Box::new(move |window, cx| {
                    if let Some(this) = weak_self.upgrade() {
                        this.update(cx, |this, cx| {
                            this.leader_menu = None;
                            this.toggle_file_finder(window, cx);
                        });
                    }
                }),
            }];
            let menu = cx.new(|cx| LeaderMenu::new(items, cx));
            cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
                this.leader_menu = None;
                cx.notify();
            })
            .detach();
            window.focus(&menu.focus_handle(cx), cx);
            self.leader_menu = Some(menu);
        }
        cx.notify();
    }

    fn toggle_file_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_finder.is_some() {
            self.file_finder = None;
            window.focus(&self.editor.focus_handle(cx), cx);
        } else {
            let working_dir = self.working_dir.clone();
            let weak_self = cx.entity().downgrade();
            let finder = cx.new(|cx| {
                FileFinder::new(
                    working_dir,
                    move |path, window, cx| {
                        if let Some(this) = weak_self.upgrade() {
                            this.update(cx, |this, cx| {
                                this.open_file(path, window, cx);
                            });
                        }
                    },
                    cx,
                )
            });
            cx.subscribe(&finder, |this, _, _: &DismissEvent, cx| {
                this.file_finder = None;
                cx.notify();
            })
            .detach();
            window.focus(&finder.focus_handle(cx), cx);
            self.file_finder = Some(finder);
        }
        cx.notify();
    }

    pub fn open_file(&mut self, new_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let text = read_file_or_empty(&new_path);
        self.path = new_path.clone();

        // Create new buffer with the file contents
        let buffer = cx.new(|cx| language::Buffer::local(text, cx));
        buffer.update(cx, |buffer, cx| {
            buffer.set_language_registry(self.languages.clone());

            if let Some(ext) = new_path.extension().and_then(|e| e.to_str()) {
                let languages_clone = self.languages.clone();
                let ext = ext.to_string();
                cx.spawn(async move |buffer, cx| {
                    if let Ok(lang) = languages_clone.language_for_name_or_extension(&ext).await {
                        buffer
                            .update(cx, |buf, cx| {
                                buf.set_language(Some(lang), cx);
                            })
                            .ok();
                    }
                })
                .detach();
            }
        });

        self.buffer = buffer.clone();
        let multi_buffer = cx.new(|cx| multi_buffer::MultiBuffer::singleton(buffer, cx));

        // Update editor with new buffer
        self.editor.update(cx, |editor, _cx| {
            editor.set_read_only(false);
        });

        let new_editor = cx.new(|cx| {
            editor::Editor::new(editor::EditorMode::full(), multi_buffer, None, window, cx)
        });
        self.editor = new_editor;
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }
}

impl Render for ZWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.editor.clone())
            .on_action({
                let path = self.path.clone();
                let buffer = self.buffer.clone();
                move |_: &SaveFile, _window, cx| {
                    let text = buffer.read(cx).text_snapshot().as_rope().to_string();
                    if let Err(err) = std::fs::write(&path, text) {
                        eprintln!("save failed ({}): {err}", path.display());
                    } else {
                        eprintln!("saved {}", path.display());
                    }
                }
            })
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &ToggleLeaderMenu, window, cx| {
                this.toggle_leader_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFileFinder, window, cx| {
                this.toggle_file_finder(window, cx);
            }))
            .when_some(self.leader_menu.clone(), |el, menu| el.child(menu))
            .when_some(self.file_finder.clone(), |el, finder| el.child(finder))
    }
}

pub fn read_file_or_empty(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Initialize the z app with all necessary subsystems
pub fn init(cx: &mut App) {
    settings::init(cx);
    theme::init(theme::LoadThemes::JustBase, cx);
    zed_actions::init();
    editor::init(cx);
    vim::init(cx);
}

/// Create and initialize a language registry with all supported languages
pub fn create_language_registry(cx: &mut App) -> Arc<LanguageRegistry> {
    let languages = Arc::new(LanguageRegistry::new(cx.background_executor().clone()));
    let fs = Arc::new(fs::RealFs::new(None, cx.background_executor().clone()));
    let node_runtime = NodeRuntime::unavailable();
    languages::init(languages.clone(), fs, node_runtime, cx);
    languages.set_theme(cx.theme().clone());
    languages
}

/// Enable vim mode via settings
pub fn enable_vim_mode(cx: &mut App) {
    SettingsStore::update_global(cx, |store, cx| {
        store.set_user_settings(r#"{"vim_mode": true}"#, cx).ok();
    });
}

/// Load default and vim keymaps
pub fn load_keymaps(cx: &mut App) {
    if let Ok(keybindings) =
        KeymapFile::load_asset_allow_partial_failure(settings::DEFAULT_KEYMAP_PATH, cx)
    {
        cx.bind_keys(keybindings);
    }
    if let Ok(vim_keybindings) =
        KeymapFile::load_asset_allow_partial_failure(settings::VIM_KEYMAP_PATH, cx)
    {
        cx.bind_keys(vim_keybindings);
    }

    cx.bind_keys([
        KeyBinding::new("cmd-s", SaveFile, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-p", OpenFileFinder, None),
    ]);

    cx.bind_keys(leader_menu::create_leader_menu_keybindings());
    cx.bind_keys(file_finder::create_file_finder_keybindings());

    cx.bind_keys([KeyBinding::new(
        "space",
        ToggleLeaderMenu,
        Some("vim_mode == normal"),
    )]);
}

fn detect_language_id(path: &Path) -> String {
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
