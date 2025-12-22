use gpui::{actions, App, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, KeyBinding, Render, Window};
use ui::prelude::*;

actions!(leader_menu, [Toggle, Dismiss]);

type LeaderAction = Box<dyn Fn(&mut Window, &mut App)>;

pub struct LeaderMenuItem {
    pub key: char,
    pub label: SharedString,
    pub action: LeaderAction,
}

pub struct LeaderMenu {
    items: Vec<LeaderMenuItem>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for LeaderMenu {}

impl LeaderMenu {
    pub fn new(items: Vec<LeaderMenuItem>, cx: &mut Context<Self>) -> Self {
        Self {
            items,
            focus_handle: cx.focus_handle(),
        }
    }

    fn dismiss(&mut self, _: &Dismiss, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn handle_key(&mut self, key: char, window: &mut Window, cx: &mut Context<Self>) {
        for item in &self.items {
            if item.key == key {
                (item.action)(window, cx);
                cx.emit(DismissEvent);
                return;
            }
        }
        cx.emit(DismissEvent);
    }
}

impl Focusable for LeaderMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LeaderMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors();

        let items: Vec<_> = self
            .items
            .iter()
            .map(|item| (item.key, item.label.clone()))
            .collect();

        div()
            .track_focus(&self.focus_handle)
            .key_context("LeaderMenu")
            .on_action(cx.listener(Self::dismiss))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(ch) = event.keystroke.key.chars().next() {
                    this.handle_key(ch, window, cx);
                }
            }))
            .absolute()
            .bottom_8()
            .left(px(100.))
            .right(px(100.))
            .bg(colors.surface_background)
            .border_1()
            .border_color(colors.border)
            .rounded_md()
            .shadow_lg()
            .p_2()
            .child(
                div()
                    .text_sm()
                    .text_color(colors.text_muted)
                    .mb_2()
                    .child("Leader key menu"),
            )
            .children(items.into_iter().map(|(key, label)| {
                div()
                    .flex()
                    .gap_3()
                    .py_1()
                    .px_2()
                    .rounded_sm()
                    .hover(|s| s.bg(colors.ghost_element_hover))
                    .child(
                        div()
                            .px_2()
                            .py_px()
                            .bg(colors.element_background)
                            .border_1()
                            .border_color(colors.border)
                            .rounded_sm()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(key.to_string()),
                    )
                    .child(div().text_sm().text_color(colors.text).child(label))
            }))
    }
}

pub fn create_leader_menu_keybindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", Dismiss, Some("LeaderMenu"))]
}
