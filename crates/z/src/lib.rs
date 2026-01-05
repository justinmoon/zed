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
pub mod lsp_info;
pub mod lsp_status;
pub mod symbol_finder;
pub mod test;
mod embedded;

use crate::lsp::{detect_language_id, LspAdapter, LspRegistry};
use crate::lsp_info::LspInfo;
use crate::lsp_status::{LspStatus, MessageLevel};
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
        OpenSymbolFinder,
        OpenLspInfo,
        GoBack,
        GoForward
    ]
);

#[derive(Clone, Debug)]
struct NavEntry {
    path: PathBuf,
    position: language::Point,
}

struct NavHistory {
    entries: Vec<NavEntry>,
    current_index: Option<usize>,
}

impl NavHistory {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            current_index: None,
        }
    }

    fn push(&mut self, path: PathBuf, position: language::Point) {
        let entry = NavEntry { path, position };

        if let Some(index) = self.current_index {
            self.entries.truncate(index + 1);
        }

        if let Some(last) = self.entries.last()
            && last.path == entry.path
        {
            let row_diff = (last.position.row as i32 - position.row as i32).abs();
            if row_diff < 5 {
                return;
            }
        }

        self.entries.push(entry);
        if self.entries.len() > 100 {
            self.entries.remove(0);
        }
        self.current_index = Some(self.entries.len() - 1);
    }

    fn go_back(&mut self) -> Option<NavEntry> {
        let index = self.current_index?;
        if index > 0 {
            self.current_index = Some(index - 1);
            Some(self.entries[index - 1].clone())
        } else {
            None
        }
    }

    fn go_forward(&mut self) -> Option<NavEntry> {
        let index = self.current_index?;
        if index + 1 < self.entries.len() {
            self.current_index = Some(index + 1);
            Some(self.entries[index + 1].clone())
        } else {
            None
        }
    }
}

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
    lsp_info: Option<Entity<LspInfo>>,
    lsp_registry: LspRegistry,
    lsp_adapter: Option<std::rc::Rc<LspAdapter>>,
    current_language_id: String,
    pub lsp_status: LspStatus,
    nav_history: NavHistory,
    nav_in_progress: bool,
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
                    let range_start = range.start;
                    window.defer(cx, move |window, cx| {
                        this.update(cx, |this, cx| {
                            this.open_file_at_point(path, range_start, window, cx);
                        });
                    });
                } else if std::env::var_os("Z_DEBUG_GD").is_some() {
                    eprintln!("[gd] no path registered for cross-file buffer {buffer_id}");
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
        let window_handle = window.window_handle();
        let weak_self = cx.entity().downgrade();
        lsp_registry.set_progress_callback(Some(Box::new({
            let weak_self = weak_self.clone();
            move |server_id, token, progress, cx| {
                let Some(this) = weak_self.upgrade() else {
                    return;
                };

                let progress_token = lsp_status::ProgressToken { server_id, token };

                window_handle
                    .update(cx, |_, _window, cx| {
                        this.update(cx, |this, cx| {
                            match progress {
                                ::lsp::WorkDoneProgress::Begin(report) => {
                                    this.lsp_status.begin_progress(
                                        progress_token,
                                        report.title.clone(),
                                        report.message.clone(),
                                        report.percentage,
                                    );
                                }
                                ::lsp::WorkDoneProgress::Report(report) => {
                                    this.lsp_status.report_progress(
                                        &progress_token,
                                        report.message.clone(),
                                        report.percentage,
                                    );
                                }
                                ::lsp::WorkDoneProgress::End(report) => {
                                    this.lsp_status.end_progress(
                                        &progress_token,
                                        report.message.clone(),
                                    );
                                }
                            }
                            cx.notify();
                        });
                    })
                    .ok();
            }
        })));

        lsp_registry.set_message_callback(Some(Box::new({
            let weak_self = weak_self.clone();
            move |_server_id, msg_type, message, cx| {
                let Some(this) = weak_self.upgrade() else {
                    return;
                };

                let level = match msg_type {
                    ::lsp::MessageType::ERROR => MessageLevel::Error,
                    ::lsp::MessageType::WARNING => MessageLevel::Warning,
                    ::lsp::MessageType::INFO => MessageLevel::Info,
                    _ => MessageLevel::Log,
                };

                window_handle
                    .update(cx, |_, _window, cx| {
                        this.update(cx, |this, cx| {
                            this.lsp_status.add_message(level, message);
                            cx.notify();
                        });
                    })
                    .ok();
            }
        })));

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
            lsp_info: None,
            lsp_registry,
            lsp_adapter: None,
            current_language_id: language_id,
            lsp_status: LspStatus::new(),
            nav_history: NavHistory::new(),
            nav_in_progress: false,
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
            let weak_self2 = weak_self.clone();
            let items = vec![
                LeaderMenuItem {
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
                },
                LeaderMenuItem {
                    key: 'l',
                    label: SharedString::from("LSP Info"),
                    action: Box::new(move |window, cx| {
                        if let Some(this) = weak_self2.upgrade() {
                            this.update(cx, |this, cx| {
                                this.leader_menu = None;
                                this.toggle_lsp_info(window, cx);
                            });
                        }
                    }),
                },
            ];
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

    fn toggle_lsp_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lsp_info.is_some() {
            self.lsp_info = None;
            window.focus(&self.editor.focus_handle(cx), cx);
        } else {
            let zwindow = cx.entity().clone();
            let info = cx.new(|cx| LspInfo::new(zwindow, cx));
            cx.subscribe(&info, |this, _, _: &DismissEvent, cx| {
                this.lsp_info = None;
                cx.notify();
            })
            .detach();
            window.focus(&info.focus_handle(cx), cx);
            self.lsp_info = Some(info);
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
                    let range_start = range.start;
                    window.defer(cx, move |window, cx| {
                        this.update(cx, |this, cx| {
                            this.open_file_at_point(path, range_start, window, cx);
                        });
                    });
                } else if std::env::var_os("Z_DEBUG_GD").is_some() {
                    eprintln!("[gd] no path registered for cross-file buffer {buffer_id}");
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

        self.lsp_status.clear_error();
        cx.notify();
    }

    fn current_cursor_position(&self, cx: &App) -> language::Point {
        use multi_buffer::ToPoint as _;
        let snapshot = self.editor.read(cx).buffer().read(cx).read(cx);
        let anchor = self.editor.read(cx).selections.newest_anchor().head();
        anchor.to_point(&snapshot)
    }

    /// Opens a file and navigates to a specific point.
    fn open_file_at_point(
        &mut self,
        path: PathBuf,
        point: language::Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.nav_in_progress {
            let current_pos = self.current_cursor_position(cx);
            self.nav_history.push(self.path.clone(), current_pos);
        }

        self.open_file(path.clone(), window, cx);

        self.editor.update(cx, |editor, cx| {
            editor.change_selections(
                editor::SelectionEffects::default(),
                window,
                cx,
                |selections| {
                    selections.select_ranges([point..point]);
                },
            );
        });

        if !self.nav_in_progress {
            self.nav_history.push(path, point);
        }
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_pos = self.current_cursor_position(cx);
        self.nav_history.push(self.path.clone(), current_pos);

        if let Some(entry) = self.nav_history.go_back() {
            self.nav_in_progress = true;
            if entry.path != self.path {
                self.open_file(entry.path, window, cx);
            }
            self.editor.update(cx, |editor, cx| {
                editor.change_selections(
                    editor::SelectionEffects::default(),
                    window,
                    cx,
                    |selections| {
                        selections.select_ranges([entry.position..entry.position]);
                    },
                );
            });
            self.nav_in_progress = false;
        }
    }

    fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.nav_history.go_forward() {
            self.nav_in_progress = true;
            if entry.path != self.path {
                self.open_file(entry.path, window, cx);
            }
            self.editor.update(cx, |editor, cx| {
                editor.change_selections(
                    editor::SelectionEffects::default(),
                    window,
                    cx,
                    |selections| {
                        selections.select_ranges([entry.position..entry.position]);
                    },
                );
            });
            self.nav_in_progress = false;
        }
    }

    fn status_bar_text(&self) -> SharedString {
        self.lsp_status.state().display_text()
    }

    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, window, cx));
    }

    pub fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.editor.focus_handle(cx), cx);
    }

    pub fn save(&self, cx: &App) {
        self.save_file(cx);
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
        let theme = cx.theme();
        let colors = theme.colors();
        let status_colors = theme.status();
        let status_text = self.status_bar_text();
        let state = self.lsp_status.state();
        let status_bg = match &state {
            lsp_status::LspState::Ready => colors.status_bar_background,
            lsp_status::LspState::Indexing { .. } => colors.status_bar_background,
            lsp_status::LspState::Error { .. } => status_colors.error_background,
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .relative()
                    .child(self.editor.clone())
                    .when_some(self.leader_menu.clone(), |el, menu| el.child(menu))
                    .when_some(self.file_finder.clone(), |el, finder| el.child(finder))
                    .when_some(self.symbol_finder.clone(), |el, finder| el.child(finder))
                    .when_some(self.lsp_info.clone(), |el, info| el.child(info)),
            )
            .child(
                div()
                    .h_6()
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(status_bg)
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.text_muted)
                            .child(status_text),
                    ),
            )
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
            .on_action(cx.listener(|this, _: &OpenLspInfo, window, cx| {
                this.toggle_lsp_info(window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| {
                this.go_back(window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| {
                this.go_forward(window, cx);
            }))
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
    cx.bind_keys(lsp_info::create_lsp_info_keybindings());

    cx.bind_keys([KeyBinding::new(
        "space",
        ToggleLeaderMenu,
        Some("vim_mode == normal"),
    )]);

    cx.bind_keys([
        KeyBinding::new("ctrl-o", GoBack, Some("vim_mode == normal")),
        KeyBinding::new("ctrl-i", GoForward, Some("vim_mode == normal")),
    ]);
}
