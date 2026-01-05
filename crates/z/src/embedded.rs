use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AppContext, Application, WindowHandle, WindowOptions};
use language::LanguageRegistry;
use theme::ActiveTheme as _;

use crate::{
    ZWindow, create_language_registry, enable_vim_mode, init, load_embedded_fonts, load_keymaps,
    read_file_or_empty, Assets,
};

struct ZedEmbeddedState {
    app: Application,
    languages: Arc<LanguageRegistry>,
}

thread_local! {
    static EMBEDDED_STATE: RefCell<Option<ZedEmbeddedState>> = RefCell::new(None);
}

fn init_state() -> Result<ZedEmbeddedState, String> {
    let app = Application::new().with_assets(Assets);
    let languages_cell: Rc<RefCell<Option<Arc<LanguageRegistry>>>> = Rc::new(RefCell::new(None));
    let languages_cell_clone = languages_cell.clone();

    app.run_embedded(move |cx| {
        load_embedded_fonts(cx);
        init(cx);
        enable_vim_mode(cx);
        let languages = create_language_registry(cx);
        load_keymaps(cx);

        let languages_for_theme = languages.clone();
        cx.observe_global::<theme::GlobalTheme>(move |cx| {
            languages_for_theme.set_theme(cx.theme().clone());
        })
        .detach();

        *languages_cell_clone.borrow_mut() = Some(languages);
    });

    let languages = languages_cell
        .borrow_mut()
        .take()
        .ok_or_else(|| "failed to initialize language registry".to_string())?;

    Ok(ZedEmbeddedState { app, languages })
}

fn with_state<T>(f: impl FnOnce(&mut ZedEmbeddedState) -> Result<T, String>) -> Result<T, String> {
    EMBEDDED_STATE.with(|cell| {
        if cell.borrow().is_none() {
            let state = init_state()?;
            *cell.borrow_mut() = Some(state);
        }

        let mut state_ref = cell.borrow_mut();
        let state = state_ref.as_mut().ok_or_else(|| "state unavailable".to_string())?;
        f(state)
    })
}

#[repr(C)]
pub struct zed_editor_t {
    window: WindowHandle<ZWindow>,
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_embed_init() -> bool {
    with_state(|_| Ok(())).is_ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_editor_create(host_view: *mut c_void, path: *const c_char) -> *mut zed_editor_t {
    if host_view.is_null() || path.is_null() {
        return std::ptr::null_mut();
    }

    let path = unsafe { CStr::from_ptr(path) };
    let path = match path.to_str() {
        Ok(path) => PathBuf::from(path),
        Err(_) => return std::ptr::null_mut(),
    };
    let initial_text = read_file_or_empty(&path);

    let result = with_state(|state| {
        let languages = state.languages.clone();
        let path_for_window = path.clone();
        let initial_text = initial_text.clone();
        state
            .app
            .update(|cx| {
                let mut window_options = WindowOptions::default();
                window_options.titlebar = None;
                window_options.is_movable = false;
                window_options.is_resizable = false;
                window_options.is_minimizable = false;

                cx.open_embedded_window(host_view, window_options, move |window, cx| {
                    cx.new(|cx| {
                        ZWindow::new(path_for_window, initial_text, languages, window, cx)
                    })
                })
            })
            .map_err(|err| err.to_string())
    });

    match result {
        Ok(window) => Box::into_raw(Box::new(zed_editor_t { window })),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_editor_destroy(editor: *mut zed_editor_t) {
    if editor.is_null() {
        return;
    }

    let editor = unsafe { Box::from_raw(editor) };
    let _ = with_state(|state| {
        state
            .app
            .update(|cx| {
                editor
                    .window
                    .update(cx, |_, window, _| {
                        window.remove_window();
                    })
                    .map_err(|err| err.to_string())
            })
            .map_err(|err| err.to_string())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_editor_set_text(editor: *mut zed_editor_t, text: *const c_char) -> bool {
    if editor.is_null() || text.is_null() {
        return false;
    }

    let text = unsafe { CStr::from_ptr(text) };
    let text = match text.to_str() {
        Ok(text) => text.to_string(),
        Err(_) => return false,
    };
    let editor = unsafe { &mut *editor };

    with_state(|state| {
        state
            .app
            .update(|cx| {
                editor
                    .window
                    .update(cx, |this, window, cx| {
                        this.set_text(text, window, cx);
                    })
                    .map_err(|err| err.to_string())
            })
            .map_err(|err| err.to_string())
    })
    .is_ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_editor_save(editor: *mut zed_editor_t) -> bool {
    if editor.is_null() {
        return false;
    }

    let editor = unsafe { &mut *editor };
    with_state(|state| {
        state
            .app
            .update(|cx| {
                editor
                    .window
                    .update(cx, |this, _window, cx| {
                        this.save(cx);
                    })
                    .map_err(|err| err.to_string())
            })
            .map_err(|err| err.to_string())
    })
    .is_ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn zed_editor_focus(editor: *mut zed_editor_t) -> bool {
    if editor.is_null() {
        return false;
    }

    let editor = unsafe { &mut *editor };
    with_state(|state| {
        state
            .app
            .update(|cx| {
                editor
                    .window
                    .update(cx, |this, window, cx| {
                        this.focus_editor(window, cx);
                        window.activate_window();
                    })
                    .map_err(|err| err.to_string())
            })
            .map_err(|err| err.to_string())
    })
    .is_ok()
}
