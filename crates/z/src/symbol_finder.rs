use std::path::PathBuf;

use gpui::{
    actions, div, prelude::*, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use theme::ActiveTheme as _;

use crate::lsp::LspRegistry;

actions!(symbol_finder, [Dismiss, SelectNext, SelectPrev, Confirm]);

pub fn create_symbol_finder_keybindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("escape", Dismiss, Some("SymbolFinder")),
        KeyBinding::new("up", SelectPrev, Some("SymbolFinder")),
        KeyBinding::new("down", SelectNext, Some("SymbolFinder")),
        KeyBinding::new("enter", Confirm, Some("SymbolFinder")),
    ]
}

pub struct SymbolFinder {
    focus_handle: FocusHandle,
    query: String,
    symbols: Vec<lsp::SymbolInformation>,
    selected_index: usize,
    lsp_registry: LspRegistry,
    file_path: PathBuf,
    language_id: String,
    #[allow(clippy::type_complexity)]
    on_select: Box<dyn Fn(lsp::SymbolInformation, &mut Window, &mut App)>,
}

impl SymbolFinder {
    pub fn new(
        lsp_registry: LspRegistry,
        file_path: PathBuf,
        language_id: String,
        on_select: impl Fn(lsp::SymbolInformation, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        Self {
            focus_handle,
            query: String::new(),
            symbols: Vec::new(),
            selected_index: 0,
            lsp_registry,
            file_path,
            language_id,
            on_select: Box::new(on_select),
        }
    }

    fn on_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.clone();
        let lsp_registry = self.lsp_registry.clone();
        let file_path = self.file_path.clone();
        let language_id = self.language_id.clone();

        cx.spawn_in(window, async move |this, cx| {
            let symbols_task = cx.update(|_, cx| {
                lsp_registry.workspace_symbols(&query, &file_path, &language_id, cx)
            })?;

            let symbols = symbols_task.await.unwrap_or_default();

            this.update(cx, |this, cx| {
                this.symbols = symbols;
                this.selected_index = 0;
                cx.notify();
            })
        })
        .detach();
    }

    fn select_next(&mut self, cx: &mut Context<Self>) {
        if !self.symbols.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.symbols.len();
            cx.notify();
        }
    }

    fn select_prev(&mut self, cx: &mut Context<Self>) {
        if !self.symbols.is_empty() {
            self.selected_index = if self.selected_index == 0 {
                self.symbols.len() - 1
            } else {
                self.selected_index - 1
            };
            cx.notify();
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(symbol) = self.symbols.get(self.selected_index).cloned() {
            (self.on_select)(symbol, window, cx);
            cx.emit(DismissEvent);
        }
    }
}

impl EventEmitter<DismissEvent> for SymbolFinder {}

impl Focusable for SymbolFinder {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SymbolFinder {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();

        div()
            .track_focus(&self.focus_handle)
            .key_context("SymbolFinder")
            .absolute()
            .top_12()
            .left_1_4()
            .w_1_2()
            .max_h_96()
            .bg(colors.background)
            .border_1()
            .border_color(colors.border)
            .rounded_md()
            .shadow_lg()
            .overflow_hidden()
            .on_action(cx.listener(|_this, _: &Dismiss, _window, cx| {
                cx.emit(DismissEvent);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _window, cx| {
                this.select_next(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPrev, _window, cx| {
                this.select_prev(cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.confirm(window, cx);
            }))
            .child(
                div()
                    .p_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .id("symbol-input")
                            .w_full()
                            .px_2()
                            .py_1()
                            .bg(colors.editor_background)
                            .rounded_sm()
                            .child(if self.query.is_empty() {
                                SharedString::from("Search workspace symbols...")
                            } else {
                                SharedString::from(self.query.clone())
                            }),
                    ),
            )
            .child(
                div()
                    .id("symbol-list")
                    .flex()
                    .flex_col()
                    .max_h_80()
                    .overflow_y_scroll()
                    .children(self.symbols.iter().enumerate().map(|(i, symbol)| {
                        let is_selected = i == self.selected_index;
                        let symbol_name = symbol.name.clone();
                        let symbol_kind = format_symbol_kind(symbol.kind);

                        div()
                            .id(("symbol", i))
                            .px_3()
                            .py_2()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(colors.element_selected))
                            .hover(|el| el.bg(colors.element_hover))
                            .on_click({
                                let symbol = symbol.clone();
                                cx.listener(move |this, _, window, cx| {
                                    (this.on_select)(symbol.clone(), window, cx);
                                    cx.emit(DismissEvent);
                                })
                            })
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.text_muted)
                                            .child(SharedString::from(symbol_kind)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(colors.text)
                                            .child(SharedString::from(symbol_name)),
                                    ),
                            )
                    })),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke.key;
                if key.len() == 1 {
                    let c = key.chars().next().unwrap();
                    if c.is_alphanumeric() || c == '_' || c == ':' || c == '.' || c == '-' {
                        this.query.push(c);
                        this.on_input(window, cx);
                        cx.notify();
                    }
                } else if key == "backspace" && !this.query.is_empty() {
                    this.query.pop();
                    this.on_input(window, cx);
                    cx.notify();
                } else if key == "space" {
                    this.query.push(' ');
                    this.on_input(window, cx);
                    cx.notify();
                }
            }))
    }
}

fn format_symbol_kind(kind: lsp::SymbolKind) -> &'static str {
    match kind {
        lsp::SymbolKind::FILE => "file",
        lsp::SymbolKind::MODULE => "mod",
        lsp::SymbolKind::NAMESPACE => "ns",
        lsp::SymbolKind::PACKAGE => "pkg",
        lsp::SymbolKind::CLASS => "class",
        lsp::SymbolKind::METHOD => "meth",
        lsp::SymbolKind::PROPERTY => "prop",
        lsp::SymbolKind::FIELD => "field",
        lsp::SymbolKind::CONSTRUCTOR => "ctor",
        lsp::SymbolKind::ENUM => "enum",
        lsp::SymbolKind::INTERFACE => "iface",
        lsp::SymbolKind::FUNCTION => "fn",
        lsp::SymbolKind::VARIABLE => "var",
        lsp::SymbolKind::CONSTANT => "const",
        lsp::SymbolKind::STRING => "str",
        lsp::SymbolKind::NUMBER => "num",
        lsp::SymbolKind::BOOLEAN => "bool",
        lsp::SymbolKind::ARRAY => "arr",
        lsp::SymbolKind::OBJECT => "obj",
        lsp::SymbolKind::KEY => "key",
        lsp::SymbolKind::NULL => "null",
        lsp::SymbolKind::ENUM_MEMBER => "enum",
        lsp::SymbolKind::STRUCT => "struct",
        lsp::SymbolKind::EVENT => "event",
        lsp::SymbolKind::OPERATOR => "op",
        lsp::SymbolKind::TYPE_PARAMETER => "type",
        _ => "?",
    }
}
