use std::{
    path::{Path, PathBuf},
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
pub mod symbol_finder;
pub mod test;

use crate::lsp::{detect_language_id, LspAdapter, LspRegistry};
use crate::symbol_finder::SymbolFinder;

use file_finder::FileFinder;
use leader_menu::{LeaderMenu, LeaderMenuItem};

actions!(
    z,
    [
        SaveFile,
        CloseWindow,
        OpenFileFinder,
        ToggleLeaderMenu,
        OpenSymbolFinder
    ]
);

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
    symbol_finder: Option<Entity<SymbolFinder>>,
    lsp_registry: LspRegistry,
    lsp_adapter: Option<std::rc::Rc<LspAdapter>>,
    current_language_id: String,
    #[allow(dead_code)]
    buffer_subscription: Option<gpui::Subscription>,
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

        buffer.update(cx, |buffer, cx| {
            buffer.set_language_registry(languages.clone());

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
        let weak_self = cx.entity().downgrade();
        let editor = cx.new(|cx| {
            let mut editor =
                editor::Editor::new(editor::EditorMode::full(), multi_buffer, None, window, cx);
            // Set up callback for cross-file navigation (since we don't have a Workspace)
            editor.set_navigate_to_buffer_callback(move |target_buffer, range, window, cx| {
                // Look up the source file path for this cross-file buffer
                let buffer_id = target_buffer.read(cx).remote_id();
                if let Some(path) = lsp::take_cross_file_buffer_path(buffer_id)
                    && let Some(this) = weak_self.upgrade()
                {
                    let range = range.clone();
                    this.update(cx, |this, cx| {
                        this.open_file_at_point(path, range.start, window, cx);
                    });
                }
            });
            editor
        });
        window.focus(&editor.focus_handle(cx), cx);

        let working_dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

        let lsp_registry = LspRegistry::new();
        let language_id = detect_language_id(&path);

        let buffer_subscription = cx.subscribe(&buffer, {
            let path = path.clone();
            let language_id = language_id.clone();
            let lsp_registry = lsp_registry.clone();
            move |_this, _buffer, event: &language::BufferEvent, cx| {
                if matches!(event, language::BufferEvent::Edited) {
                    lsp_registry.did_change(&path, &language_id, &_buffer, cx);
                }
            }
        });

        Self::start_lsp_server(
            path.clone(),
            language_id.clone(),
            buffer.clone(),
            editor.clone(),
            lsp_registry.clone(),
            window,
            cx,
        );

        Self {
            path,
            buffer,
            editor,
            languages,
            working_dir,
            leader_menu: None,
            file_finder: None,
            symbol_finder: None,
            lsp_registry,
            lsp_adapter: None,
            current_language_id: language_id,
            buffer_subscription: Some(buffer_subscription),
        }
    }

    fn start_lsp_server(
        path: PathBuf,
        language_id: String,
        buffer: Entity<language::Buffer>,
        editor: Entity<editor::Editor>,
        lsp_registry: LspRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = lsp_registry.get_or_start_server(&path, &language_id, cx);

        cx.spawn_in(window, {
            let path = path.clone();
            let language_id = language_id.clone();
            let lsp_registry = lsp_registry.clone();
            async move |this, cx| -> anyhow::Result<()> {
                let server = match task.await {
                    Ok(Some(server)) => server,
                    Ok(None) => return Ok(()),
                    Err(e) => {
                        eprintln!("Failed to start LSP server for {}: {}", language_id, e);
                        return Ok(());
                    }
                };

                cx.update(|window, cx| {
                    let adapter = std::rc::Rc::new(LspAdapter::new(server.clone(), path.clone()));

                    let _ = this.update(cx, |this, _| {
                        this.lsp_adapter = Some(adapter.clone());
                    });

                    editor.update(cx, |editor, _| {
                        editor.set_completion_provider(Some(adapter.clone()));
                        editor.set_semantics_provider(Some(adapter));
                    });

                    lsp_registry.did_open(&path, &language_id, &buffer, cx);
                    window.refresh();
                })?;

                Ok(())
            }
        })
        .detach_and_log_err(cx);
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

    fn toggle_symbol_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.symbol_finder.is_some() {
            self.symbol_finder = None;
            window.focus(&self.editor.focus_handle(cx), cx);
        } else {
            let lsp_registry = self.lsp_registry.clone();
            let file_path = self.path.clone();
            let language_id = self.current_language_id.clone();
            let weak_self = cx.entity().downgrade();
            let finder = cx.new(|cx| {
                SymbolFinder::new(
                    lsp_registry,
                    file_path,
                    language_id,
                    move |symbol, window, cx| {
                        if let Some(this) = weak_self.upgrade() {
                            this.update(cx, |this, cx| {
                                if let Ok(path) = symbol.location.uri.to_file_path() {
                                    this.open_file(path, window, cx);
                                }
                            });
                        }
                    },
                    cx,
                )
            });
            cx.subscribe(&finder, |this, _, _: &DismissEvent, cx| {
                this.symbol_finder = None;
                cx.notify();
            })
            .detach();
            window.focus(&finder.focus_handle(cx), cx);
            self.symbol_finder = Some(finder);
        }
        cx.notify();
    }

    pub fn open_file(&mut self, new_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.lsp_registry
            .did_close(&self.path, &self.current_language_id);
        self.lsp_adapter = None;

        let text = read_file_or_empty(&new_path);
        self.path = new_path.clone();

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

        let language_id = detect_language_id(&new_path);
        self.current_language_id = language_id.clone();

        self.buffer_subscription = Some(cx.subscribe(&buffer, {
            let path = new_path.clone();
            let language_id = language_id.clone();
            let lsp_registry = self.lsp_registry.clone();
            move |_this, _buffer, event: &language::BufferEvent, cx| {
                if matches!(event, language::BufferEvent::Edited) {
                    lsp_registry.did_change(&path, &language_id, &_buffer, cx);
                }
            }
        }));

        self.buffer = buffer.clone();
        let multi_buffer = cx.new(|cx| multi_buffer::MultiBuffer::singleton(buffer.clone(), cx));

        self.editor.update(cx, |editor, _cx| {
            editor.set_read_only(false);
        });

        let weak_self = cx.entity().downgrade();
        let new_editor = cx.new(|cx| {
            let mut editor =
                editor::Editor::new(editor::EditorMode::full(), multi_buffer, None, window, cx);
            // Set up callback for cross-file navigation (since we don't have a Workspace)
            editor.set_navigate_to_buffer_callback(move |target_buffer, range, window, cx| {
                let buffer_id = target_buffer.read(cx).remote_id();
                if let Some(path) = lsp::take_cross_file_buffer_path(buffer_id)
                    && let Some(this) = weak_self.upgrade()
                {
                    let range = range.clone();
                    this.update(cx, |this, cx| {
                        this.open_file_at_point(path, range.start, window, cx);
                    });
                }
            });
            editor
        });
        self.editor = new_editor.clone();
        window.focus(&self.editor.focus_handle(cx), cx);

        Self::start_lsp_server(
            new_path,
            language_id,
            buffer,
            new_editor,
            self.lsp_registry.clone(),
            window,
            cx,
        );

        cx.notify();
    }

    /// Opens a file and navigates to a specific point.
    fn open_file_at_point(
        &mut self,
        path: PathBuf,
        point: language::Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(path, window, cx);
        // Navigate to the target point after opening
        self.editor.update(cx, |editor, cx| {
            let offset = editor.buffer().read(cx).read(cx).point_to_offset(point);
            editor.change_selections(
                editor::SelectionEffects::default(),
                window,
                cx,
                |selections| {
                    selections.select_ranges([offset..offset]);
                },
            );
        });
    }

    fn save_file(&self, cx: &App) {
        let text = self.buffer.read(cx).text_snapshot().as_rope().to_string();
        if let Err(err) = std::fs::write(&self.path, text) {
            eprintln!("save failed ({}): {err}", self.path.display());
        } else {
            eprintln!("saved {}", self.path.display());
            self.lsp_registry
                .did_save(&self.path, &self.current_language_id);
        }
    }
}

impl Render for ZWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.editor.clone())
            .on_action(cx.listener(|this, _: &SaveFile, _window, cx| {
                this.save_file(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, _cx| {
                this.lsp_registry
                    .did_close(&this.path, &this.current_language_id);
                window.remove_window();
            }))
            .on_action(cx.listener(|this, _: &ToggleLeaderMenu, window, cx| {
                this.toggle_leader_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFileFinder, window, cx| {
                this.toggle_file_finder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSymbolFinder, window, cx| {
                this.toggle_symbol_finder(window, cx);
            }))
            .when_some(self.leader_menu.clone(), |el, menu| el.child(menu))
            .when_some(self.file_finder.clone(), |el, finder| el.child(finder))
            .when_some(self.symbol_finder.clone(), |el, finder| el.child(finder))
    }
}

pub fn read_file_or_empty(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

pub fn init(cx: &mut App) {
    settings::init(cx);
    theme::init(theme::LoadThemes::JustBase, cx);
    zed_actions::init();
    editor::init(cx);
    vim::init(cx);
}

pub fn create_language_registry(cx: &mut App) -> Arc<LanguageRegistry> {
    let languages = Arc::new(LanguageRegistry::new(cx.background_executor().clone()));
    let fs = Arc::new(fs::RealFs::new(None, cx.background_executor().clone()));
    let node_runtime = NodeRuntime::unavailable();
    languages::init(languages.clone(), fs, node_runtime, cx);
    languages.set_theme(cx.theme().clone());
    languages
}

pub fn enable_vim_mode(cx: &mut App) {
    SettingsStore::update_global(cx, |store, cx| {
        store.set_user_settings(r#"{"vim_mode": true}"#, cx).ok();
    });
}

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
        KeyBinding::new("cmd-shift-o", OpenSymbolFinder, None),
    ]);

    cx.bind_keys(leader_menu::create_leader_menu_keybindings());
    cx.bind_keys(file_finder::create_file_finder_keybindings());
    cx.bind_keys(symbol_finder::create_symbol_finder_keybindings());

    cx.bind_keys([KeyBinding::new(
        "space",
        ToggleLeaderMenu,
        Some("vim_mode == normal"),
    )]);
}
