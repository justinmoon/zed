use std::path::PathBuf;

use gpui::{prelude::*, px, size, App, Application, Bounds, WindowBounds, WindowOptions};
use theme::ActiveTheme as _;
use z::{
    create_language_registry, enable_vim_mode, init, load_embedded_fonts, load_keymaps,
    read_file_or_empty, Assets, ZWindow,
};

fn main() {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            eprintln!("usage: z <file>");
            std::process::exit(2);
        });

    let initial_text = read_file_or_empty(&path);

    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            load_embedded_fonts(cx);
            init(cx);
            enable_vim_mode(cx);

            let languages = create_language_registry(cx);

            load_keymaps(cx);

            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            // Observe theme changes to update language registry
            let languages_for_theme = languages.clone();
            cx.observe_global::<theme::GlobalTheme>(move |cx| {
                languages_for_theme.set_theme(cx.theme().clone());
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            let languages_for_window = languages.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        ZWindow::new(path, initial_text, languages_for_window, window, cx)
                    })
                },
            )
            .unwrap();

            cx.activate(true);
        });
}
