use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    actions, div, prelude::*, App, Context, Entity, Focusable as _, KeyBinding, UpdateGlobal as _,
    Window,
};
use language::LanguageRegistry;
use node_runtime::NodeRuntime;
use parking_lot::Mutex;
use settings::{KeymapFile, SettingsStore};
use theme::ActiveTheme as _;

pub use assets::Assets;

pub mod test;

actions!(z, [SaveFile, CloseWindow, OpenFileFinder]);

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

        Self {
            path,
            buffer,
            editor,
            languages,
        }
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
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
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
}
