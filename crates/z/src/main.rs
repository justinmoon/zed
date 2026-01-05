use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::mpsc,
};

use futures::{channel::mpsc as futures_mpsc, StreamExt};
use gpui::{
    point, prelude::*, px, size, App, Application, Bounds, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use serde::{Deserialize, Serialize};
use theme::ActiveTheme as _;
use z::{
    create_language_registry, enable_vim_mode, init, load_embedded_fonts, load_keymaps,
    read_file_or_empty, Assets, ZWindow,
};

#[derive(Debug, Clone, Copy)]
enum IpcMode {
    Stdio,
}

#[derive(Debug)]
struct CliOptions {
    path: PathBuf,
    ipc: Option<IpcMode>,
    title: Option<String>,
    embedded: bool,
}

#[derive(Debug)]
enum EditorAction {
    Ping,
    SetText(String),
    Save,
    Focus,
    Close,
}

#[derive(Debug)]
struct EditorCommand {
    action: EditorAction,
    respond_to: mpsc::Sender<Result<(), String>>,
}

#[derive(Debug, Deserialize)]
struct EditorRequest {
    id: u64,
    method: String,
    params: Option<HashMap<String, String>>,
}

#[derive(Debug, Serialize)]
struct EditorResponse {
    id: u64,
    ok: bool,
    error: Option<String>,
}

fn main() {
    let options = parse_args();
    let initial_text = read_file_or_empty(&options.path);

    let (command_tx, command_rx) = futures_mpsc::unbounded::<EditorCommand>();
    if let Some(IpcMode::Stdio) = options.ipc {
        start_stdio_ipc(command_tx.clone());
    }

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
            let window_options = window_options(&options, bounds);
            let languages_for_window = languages.clone();
            let path = options.path.clone();
            let window_handle = cx
                .open_window(
                    window_options,
                    move |window, cx| {
                        cx.new(|cx| {
                            ZWindow::new(path, initial_text, languages_for_window, window, cx)
                        })
                    },
                )
                .unwrap();

            let mut command_rx = command_rx;
            cx.spawn(move |cx: &mut gpui::AsyncApp| {
                let mut app = cx.clone();
                async move {
                    while let Some(command) = command_rx.next().await {
                        let result = match command.action {
                            EditorAction::Ping => Ok(()),
                            EditorAction::SetText(text) => window_handle
                                .update(&mut app, |this, window, cx| {
                                    this.set_text(text, window, cx);
                                })
                                .map_err(|err| err.to_string()),
                            EditorAction::Save => window_handle
                                .update(&mut app, |this, _window, cx| {
                                    this.save(cx);
                                })
                                .map_err(|err| err.to_string()),
                            EditorAction::Focus => window_handle
                                .update(&mut app, |this, window, cx| {
                                    this.focus_editor(window, cx);
                                })
                                .map_err(|err| err.to_string()),
                            EditorAction::Close => window_handle
                                .update(&mut app, |this, window, cx| {
                                    this.save(cx);
                                    window.remove_window();
                                })
                                .map_err(|err| err.to_string()),
                        };
                        let _ = command.respond_to.send(result);
                    }
                }
            })
            .detach();

            if !options.embedded {
                cx.activate(true);
            }
        });
}

fn window_options(options: &CliOptions, bounds: Bounds<gpui::Pixels>) -> WindowOptions {
    let mut window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };

    if options.embedded {
        window_options.is_resizable = true;
        window_options.is_movable = true;
        window_options.is_minimizable = false;
        window_options.focus = true;
    }

    if let Some(title) = &options.title {
        let traffic_light_position = if options.embedded {
            Some(point(px(-1000.), px(-1000.)))
        } else {
            None
        };
        window_options.titlebar = Some(TitlebarOptions {
            title: Some(title.clone().into()),
            appears_transparent: options.embedded,
            traffic_light_position,
        });
    }

    window_options
}

fn parse_args() -> CliOptions {
    let mut args = std::env::args().skip(1);
    let mut path = None;
    let mut ipc = match std::env::var("STOA_EDITOR_IPC").ok().as_deref() {
        Some("stdio") => Some(IpcMode::Stdio),
        _ => None,
    };
    let mut title = std::env::var("STOA_EDITOR_TITLE").ok();
    let mut embedded = std::env::var("STOA_EDITOR_EMBEDDED").map(|val| val != "0").unwrap_or(false);

    while let Some(arg) = args.next() {
        if arg == "--ipc=stdio" {
            ipc = Some(IpcMode::Stdio);
        } else if arg == "--embedded" {
            embedded = true;
        } else if arg == "--title" {
            title = args.next();
        } else if let Some(value) = arg.strip_prefix("--title=") {
            title = Some(value.to_string());
        } else if arg.starts_with('-') {
            continue;
        } else {
            path = Some(PathBuf::from(arg));
        }
    }

    let path = path.unwrap_or_else(|| {
        eprintln!("usage: z <file>");
        std::process::exit(2);
    });

    CliOptions {
        path,
        ipc,
        title,
        embedded,
    }
}

fn start_stdio_ipc(sender: futures_mpsc::UnboundedSender<EditorCommand>) {
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = stdin.lock().lines();
        let mut writer = io::BufWriter::new(stdout.lock());

        while let Some(line) = reader.next() {
            let line = match line {
                Ok(line) => line,
                Err(_) => break,
            };

            if line.trim().is_empty() {
                continue;
            }

            let request: EditorRequest = match serde_json::from_str(&line) {
                Ok(request) => request,
                Err(err) => {
                    let response = EditorResponse {
                        id: 0,
                        ok: false,
                        error: Some(format!("invalid request: {err}")),
                    };
                    let _ = writeln!(writer, "{}", serde_json::to_string(&response).unwrap());
                    let _ = writer.flush();
                    continue;
                }
            };

            let action = match parse_action(&request) {
                Ok(action) => action,
                Err(message) => {
                    let response = EditorResponse {
                        id: request.id,
                        ok: false,
                        error: Some(message),
                    };
                    let _ = writeln!(writer, "{}", serde_json::to_string(&response).unwrap());
                    let _ = writer.flush();
                    continue;
                }
            };

            let (resp_tx, resp_rx) = mpsc::channel();
            if sender.unbounded_send(EditorCommand { action, respond_to: resp_tx }).is_err() {
                let response = EditorResponse {
                    id: request.id,
                    ok: false,
                    error: Some("editor is not available".to_string()),
                };
                let _ = writeln!(writer, "{}", serde_json::to_string(&response).unwrap());
                let _ = writer.flush();
                continue;
            }

            let result = resp_rx
                .recv()
                .unwrap_or_else(|_| Err("editor command failed".to_string()));

            let response = EditorResponse {
                id: request.id,
                ok: result.is_ok(),
                error: result.err(),
            };
            let _ = writeln!(writer, "{}", serde_json::to_string(&response).unwrap());
            let _ = writer.flush();
        }
    });
}

fn parse_action(request: &EditorRequest) -> Result<EditorAction, String> {
    match request.method.as_str() {
        "ping" => Ok(EditorAction::Ping),
        "set_text" => {
            let params = request.params.as_ref().ok_or("missing params")?;
            let text = params
                .get("text")
                .ok_or("missing text param")?
                .to_string();
            Ok(EditorAction::SetText(text))
        }
        "save" => Ok(EditorAction::Save),
        "focus" => Ok(EditorAction::Focus),
        "close" => Ok(EditorAction::Close),
        _ => Err(format!("unknown method: {}", request.method)),
    }
}
