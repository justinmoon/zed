use std::path::{Path, PathBuf};

use assets::Assets;
use gpui::{
    actions, div, prelude::*, px, size, App, Application, Bounds, Context, Focusable as _,
    KeyBinding, UpdateGlobal as _, Window, WindowBounds, WindowOptions,
};
use parking_lot::Mutex;
use settings::{KeymapFile, SettingsStore};

actions!(z, [SaveFile, CloseWindow]);

fn load_embedded_fonts(cx: &App) {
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

struct ZWindow {
    path: PathBuf,
    buffer: gpui::Entity<language::Buffer>,
    editor: gpui::Entity<editor::Editor>,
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

fn read_file_or_empty(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            eprintln!("usage: z <file>");
            std::process::exit(2);
        });

    let initial_text = read_file_or_empty(&path);

    Application::new().with_assets(Assets).run(move |cx: &mut App| {
        load_embedded_fonts(cx);
        settings::init(cx);
        theme::init(theme::LoadThemes::JustBase, cx);

        // Enable vim mode
        SettingsStore::update_global(cx, |store, cx| {
            store.set_user_settings(r#"{"vim_mode": true}"#, cx).ok();
        });

        // Initialize editor actions and vim
        zed_actions::init();
        editor::init(cx);
        vim::init(cx);

        // Load default macOS keymap + vim keymap (allow partial failures for missing actions)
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
        ]);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                let buffer = cx.new(|cx| language::Buffer::local(initial_text, cx));
                let multi_buffer =
                    cx.new(|cx| multi_buffer::MultiBuffer::singleton(buffer.clone(), cx));

                let editor = cx.new(|cx| {
                    editor::Editor::new(editor::EditorMode::full(), multi_buffer, None, window, cx)
                });
                window.focus(&editor.focus_handle(cx), cx);

                cx.new(|_| ZWindow { path, buffer, editor })
            },
        )
        .unwrap();

        cx.activate(true);
    });
}
