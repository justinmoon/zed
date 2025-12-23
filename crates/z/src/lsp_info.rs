use gpui::{
    actions, div, prelude::*, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use theme::ActiveTheme as _;

use crate::lsp_status::{LspEvent, LspEventKind, LspStatus, MessageLevel};
use crate::ZWindow;

actions!(lsp_info, [Dismiss]);

pub fn create_lsp_info_keybindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", Dismiss, Some("LspInfo"))]
}

pub struct LspInfo {
    focus_handle: FocusHandle,
    zwindow: WeakEntity<ZWindow>,
    #[allow(dead_code)]
    subscription: gpui::Subscription,
}

impl LspInfo {
    pub fn new(zwindow: Entity<ZWindow>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&zwindow, |_, _, cx| cx.notify());
        Self {
            focus_handle: cx.focus_handle(),
            zwindow: zwindow.downgrade(),
            subscription,
        }
    }

    fn lsp_status<'a>(&self, cx: &'a App) -> Option<&'a LspStatus> {
        self.zwindow.upgrade().map(|zw| &zw.read(cx).lsp_status)
    }
}

impl EventEmitter<DismissEvent> for LspInfo {}

impl Focusable for LspInfo {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LspInfo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors();
        let status_colors = theme.status();

        let Some(status) = self.lsp_status(cx) else {
            return div();
        };

        let state = status.state();
        let events: Vec<_> = status.recent_events(50).into_iter().cloned().collect();

        div()
            .track_focus(&self.focus_handle)
            .key_context("LspInfo")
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
            .child(
                div()
                    .p_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .child("LSP Information"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(status_color(&state, status_colors))
                            .text_xs()
                            .text_color(colors.text)
                            .child(state.display_text()),
                    ),
            )
            .child(
                div()
                    .id("lsp-events-list")
                    .flex()
                    .flex_col()
                    .max_h_80()
                    .overflow_y_scroll()
                    .p_2()
                    .when(events.is_empty(), |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_6()
                                .text_sm()
                                .text_color(colors.text_muted)
                                .text_center()
                                .child("No LSP events yet"),
                        )
                    })
                    .children(events.iter().enumerate().map(|(i, event)| {
                        render_event(i, event, colors, status_colors)
                    })),
            )
    }
}

fn status_color(state: &crate::lsp_status::LspState, status: &theme::StatusColors) -> gpui::Hsla {
    match state {
        crate::lsp_status::LspState::Ready => status.success_background,
        crate::lsp_status::LspState::Indexing { .. } => status.info_background,
        crate::lsp_status::LspState::Error { .. } => status.error_background,
    }
}

fn render_event(
    index: usize,
    event: &LspEvent,
    colors: &theme::ThemeColors,
    status: &theme::StatusColors,
) -> impl IntoElement {
    let age_secs = event.age().as_secs();
    let age_text = if age_secs < 60 {
        format!("{}s ago", age_secs)
    } else if age_secs < 3600 {
        format!("{}m ago", age_secs / 60)
    } else {
        format!("{}h ago", age_secs / 3600)
    };

    let (icon, text_color) = match &event.kind {
        LspEventKind::Progress { .. } => ("↻", colors.text),
        LspEventKind::ProgressEnd { .. } => ("✓", status.success),
        LspEventKind::Message { level, .. } => match level {
            MessageLevel::Error => ("✗", status.error),
            MessageLevel::Warning => ("⚠", status.warning),
            MessageLevel::Info => ("ℹ", colors.text),
            MessageLevel::Log => ("·", colors.text_muted),
        },
    };

    div()
        .id(("lsp-event", index))
        .px_2()
        .py_1()
        .flex()
        .gap_2()
        .items_start()
        .rounded_sm()
        .hover(|el| el.bg(colors.element_hover))
        .child(
            div()
                .text_sm()
                .text_color(text_color)
                .w_4()
                .child(SharedString::from(icon)),
        )
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(text_color)
                .child(SharedString::from(event.display_text())),
        )
        .child(
            div()
                .text_xs()
                .text_color(colors.text_muted)
                .child(SharedString::from(age_text)),
        )
}
