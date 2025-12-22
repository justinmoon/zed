use std::path::{Path, PathBuf};

use gpui::{
    actions, div, prelude::*, px, size, App, Application, Bounds, Context, Focusable as _,
    KeyBinding, Window, WindowBounds, WindowOptions,
};

actions!(z, [SaveFile, CloseWindow]);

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

    Application::new().run(move |cx: &mut App| {
        settings::init(cx);
        theme::init(theme::LoadThemes::JustBase, cx);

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
