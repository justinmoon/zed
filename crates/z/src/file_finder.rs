use std::path::PathBuf;

use gpui::{actions, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, Render, Window};
use ui::prelude::*;

actions!(z_file_finder, [Dismiss, Confirm, SelectNext, SelectPrev]);

type FileSelectCallback = Box<dyn Fn(PathBuf, &mut Window, &mut App)>;

#[derive(Clone)]
struct FileMatch {
    path: PathBuf,
    name: String,
    parent: String,
    score: f64,
}

pub struct FileFinder {
    query: String,
    matches: Vec<FileMatch>,
    all_paths: Vec<PathBuf>,
    selected_index: usize,
    focus_handle: FocusHandle,
    on_select: FileSelectCallback,
}

impl EventEmitter<DismissEvent> for FileFinder {}

impl FileFinder {
    pub fn new(
        root_dir: PathBuf,
        on_select: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let all_paths = collect_files(&root_dir, 1000);

        let mut finder = Self {
            query: String::new(),
            matches: Vec::new(),
            all_paths,
            selected_index: 0,
            focus_handle: cx.focus_handle(),
            on_select: Box::new(on_select),
        };
        finder.update_matches();
        finder
    }

    fn update_matches(&mut self) {
        let query_lower = self.query.to_lowercase();

        let mut scored: Vec<FileMatch> = self
            .all_paths
            .iter()
            .filter_map(|path| {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let parent = path
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                if query_lower.is_empty() {
                    return Some(FileMatch {
                        path: path.clone(),
                        name,
                        parent,
                        score: 1.0,
                    });
                }

                let name_lower = name.to_lowercase();
                let path_lower = path.to_string_lossy().to_lowercase();

                let score = if name_lower.starts_with(&query_lower) {
                    100.0 - (name.len() as f64 * 0.1)
                } else if name_lower.contains(&query_lower) {
                    50.0 - (name.len() as f64 * 0.1)
                } else if path_lower.contains(&query_lower) {
                    25.0 - (path.to_string_lossy().len() as f64 * 0.01)
                } else if fuzzy_match(&name_lower, &query_lower) {
                    10.0
                } else {
                    return None;
                };

                Some(FileMatch {
                    path: path.clone(),
                    name,
                    parent,
                    score,
                })
            })
            .collect();

        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        self.matches = scored.into_iter().take(20).collect();
        self.selected_index = 0;
    }

    fn dismiss(&mut self, _: &Dismiss, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected) = self.matches.get(self.selected_index) {
            (self.on_select)(selected.path.clone(), window, cx);
        }
        cx.emit(DismissEvent);
    }

    fn select_next(&mut self, _: &SelectNext, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.matches.len();
            cx.notify();
        }
    }

    fn select_prev(&mut self, _: &SelectPrev, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.matches.is_empty() {
            self.selected_index = if self.selected_index == 0 {
                self.matches.len() - 1
            } else {
                self.selected_index - 1
            };
            cx.notify();
        }
    }

    fn on_input(&mut self, input: &str, _window: &mut Window, cx: &mut Context<Self>) {
        self.query.push_str(input);
        self.update_matches();
        cx.notify();
    }

    fn on_backspace(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.query.pop();
        self.update_matches();
        cx.notify();
    }
}

fn fuzzy_match(text: &str, pattern: &str) -> bool {
    let mut pattern_chars = pattern.chars().peekable();
    for c in text.chars() {
        if pattern_chars.peek() == Some(&c) {
            pattern_chars.next();
        }
    }
    pattern_chars.peek().is_none()
}

impl Focusable for FileFinder {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FileFinder {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors();

        let matches: Vec<_> = self
            .matches
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let is_selected = i == self.selected_index;
                let name = m.name.clone();
                let parent = m.parent.clone();
                (is_selected, name, parent)
            })
            .collect();

        div()
            .track_focus(&self.focus_handle)
            .key_context("ZFileFinder")
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "backspace" {
                    this.on_backspace(window, cx);
                } else if event.keystroke.key.len() == 1
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                {
                    this.on_input(&event.keystroke.key, window, cx);
                }
            }))
            .absolute()
            .top(px(100.))
            .left(px(100.))
            .right(px(100.))
            .max_h(px(400.))
            .overflow_hidden()
            .bg(colors.surface_background)
            .border_1()
            .border_color(colors.border)
            .rounded_lg()
            .shadow_xl()
            .flex()
            .flex_col()
            .child(
                div()
                    .p_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(colors.text_muted)
                                    .text_sm()
                                    .child("Find file:"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(colors.text)
                                    .child(if self.query.is_empty() {
                                        SharedString::from("Type to search...")
                                    } else {
                                        SharedString::from(self.query.clone())
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .id("file-finder-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .p_1()
                    .children(matches.into_iter().map(|(is_selected, name, parent)| {
                        div()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .when(is_selected, |s| s.bg(colors.ghost_element_selected))
                            .hover(|s| s.bg(colors.ghost_element_hover))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_sm().text_color(colors.text).child(name))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.text_muted)
                                            .child(parent),
                                    ),
                            )
                    })),
            )
            .child(
                div()
                    .p_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .flex()
                    .gap_3()
                    .text_xs()
                    .text_color(colors.text_muted)
                    .child("↑↓ navigate")
                    .child("enter confirm")
                    .child("esc cancel"),
            )
    }
}

fn collect_files(root: &PathBuf, max_files: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_files_recursive(root, root, &mut files, max_files);
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files
}

fn collect_files_recursive(
    _root: &PathBuf,
    dir: &PathBuf,
    files: &mut Vec<PathBuf>,
    max_files: usize,
) {
    if files.len() >= max_files {
        return;
    }

    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        if files.len() >= max_files {
            break;
        }

        let path = entry.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();

        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }

        if path.is_file() {
            files.push(path);
        } else if path.is_dir() {
            collect_files_recursive(_root, &path, files, max_files);
        }
    }
}

pub fn create_file_finder_keybindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", Dismiss, Some("ZFileFinder")),
        KeyBinding::new("enter", Confirm, Some("ZFileFinder")),
        KeyBinding::new("down", SelectNext, Some("ZFileFinder")),
        KeyBinding::new("up", SelectPrev, Some("ZFileFinder")),
        KeyBinding::new("ctrl-n", SelectNext, Some("ZFileFinder")),
        KeyBinding::new("ctrl-p", SelectPrev, Some("ZFileFinder")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuzzy_match_exact() {
        assert!(fuzzy_match("main.rs", "main"));
        assert!(fuzzy_match("main.rs", "main.rs"));
    }

    #[test]
    fn test_fuzzy_match_scattered() {
        assert!(fuzzy_match("main.rs", "mrs"));
        assert!(fuzzy_match("file_finder.rs", "ffr"));
    }

    #[test]
    fn test_fuzzy_match_no_match() {
        assert!(!fuzzy_match("main.rs", "xyz"));
        assert!(!fuzzy_match("test", "zz"));
    }

    #[test]
    fn test_fuzzy_match_order_matters() {
        assert!(!fuzzy_match("main.rs", "srm"));
    }
}
