//! A single overlay card: either a question (`ask`) or a completion notice (`notify_done`).

use gpui::{
    App, Context, Div, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px, rgb, rgba,
};

use super::{CardOutcome, finish_card};
use crate::protocol::{AskOption, AskRequest, NotifyDoneRequest, OriginInfo};

/// What a card displays.
pub(super) enum CardContent {
    Ask(AskRequest),
    Done(NotifyDoneRequest),
}

impl CardContent {
    pub(super) fn request_id(&self) -> &str {
        match self {
            Self::Ask(request) => &request.request_id,
            Self::Done(request) => &request.request_id,
        }
    }

    pub(super) fn origin(&self) -> &OriginInfo {
        match self {
            Self::Ask(request) => &request.origin,
            Self::Done(request) => &request.origin,
        }
    }

    /// Approximate logical height of the rendered card, from its text length.
    pub(super) fn estimated_height(&self) -> f32 {
        const CHROME: f32 = 104.0;
        const TEXT_LINE: f32 = 22.0;
        const SMALL_LINE: f32 = 19.0;
        const OPTION_PADDING: f32 = 20.0;
        const INPUT: f32 = 42.0;

        let body = match self {
            Self::Ask(request) => {
                let context = request
                    .context
                    .as_deref()
                    .map_or(0.0, |text| wrapped_lines(text, 54) * SMALL_LINE + 8.0);
                let options: f32 = request
                    .options
                    .iter()
                    .map(|option| {
                        let label = wrapped_lines(&option.label, 46);
                        let description = option
                            .description
                            .as_deref()
                            .map_or(0.0, |text| wrapped_lines(text, 46));
                        (label + description) * SMALL_LINE + OPTION_PADDING
                    })
                    .sum();
                let input = if request.shows_text_input() {
                    INPUT
                } else {
                    0.0
                };
                wrapped_lines(&request.question, 46) * TEXT_LINE + context + options + input
            }
            Self::Done(request) => wrapped_lines(&request.summary, 46) * TEXT_LINE,
        };
        CHROME + body
    }
}

/// Number of lines `text` takes when wrapped at roughly `columns` characters.
fn wrapped_lines(text: &str, columns: usize) -> f32 {
    text.lines()
        .map(|line| line.chars().count().div_ceil(columns).max(1))
        .sum::<usize>()
        .max(1) as f32
}

pub(super) struct CardView {
    content: CardContent,
    focus_handle: FocusHandle,
    input_text: String,
}

impl CardView {
    pub(super) fn new(content: CardContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        // Focus within the window only: typing works as soon as the user clicks the card, but the
        // window itself is never activated here.
        focus_handle.focus(window, cx);

        // Alt+F4 and friends must resolve the request instead of leaving the agent waiting.
        let id = content.request_id().to_string();
        window.on_window_should_close(cx, move |_, cx| {
            finish_card(&id, CardOutcome::Dismissed, cx);
            false
        });

        Self {
            content,
            focus_handle,
            input_text: String::new(),
        }
    }

    fn finish(&self, outcome: CardOutcome, cx: &mut Context<Self>) {
        finish_card(self.content.request_id(), outcome, cx);
    }

    fn accepts_text(&self) -> bool {
        matches!(&self.content, CardContent::Ask(request) if request.shows_text_input())
    }

    fn submit_text(&self, cx: &mut Context<Self>) {
        let text = self.input_text.trim();
        if !text.is_empty() {
            self.finish(CardOutcome::Text(text.to_string()), cx);
        }
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key == "escape" {
            self.finish(CardOutcome::Dismissed, cx);
            return;
        }
        if !self.accepts_text() {
            return;
        }
        match keystroke.key.as_str() {
            "enter" => self.submit_text(cx),
            "backspace" => {
                self.input_text.pop();
                cx.notify();
            }
            _ => {
                // AltGr arrives as Ctrl+Alt together with the character it produces (e.g. `@`).
                let modifiers = keystroke.modifiers;
                let shortcut = modifiers.platform || modifiers.control != modifiers.alt;
                if let Some(text) = &keystroke.key_char
                    && !shortcut
                    && !text.chars().any(char::is_control)
                {
                    self.input_text.push_str(text);
                    cx.notify();
                }
            }
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let origin = self.content.origin();
        let badge = match (&origin.app_name, &origin.source_label) {
            (Some(app), Some(source)) => format!("{app} · {source}"),
            (Some(name), None) | (None, Some(name)) => name.clone(),
            (None, None) => "AI agent".to_string(),
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(rgba(0x5B9BFF2A))
                    .text_xs()
                    .text_color(rgb(0x9BC2FF))
                    .truncate()
                    .child(SharedString::from(badge)),
            )
            .child(
                div()
                    .id("close")
                    .cursor_pointer()
                    .flex_none()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_sm()
                    .text_color(rgb(0x9AA3B2))
                    .hover(|style| style.bg(rgba(0xFFFFFF18)).text_color(rgb(0xFFFFFF)))
                    .on_click(cx.listener(|this, _, _, cx| this.finish(CardOutcome::Dismissed, cx)))
                    .child("✕"),
            )
    }

    fn render_body(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let body = div().flex().flex_col().gap_2();
        match &self.content {
            CardContent::Done(request) => body.child(
                div()
                    .text_sm()
                    .child(SharedString::from(request.summary.clone())),
            ),
            CardContent::Ask(request) => body
                .child(
                    div()
                        .text_sm()
                        .child(SharedString::from(request.question.clone())),
                )
                .when_some(request.context.clone(), |body, context| {
                    body.child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8D96A5))
                            .child(SharedString::from(context)),
                    )
                })
                .children(
                    request
                        .options
                        .iter()
                        .enumerate()
                        .map(|(index, option)| Self::render_option(index, option, cx)),
                )
                .when(request.shows_text_input(), |body| {
                    body.child(self.render_input(active, cx))
                }),
        }
    }

    fn render_option(index: usize, option: &AskOption, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = option.id.clone();
        div()
            .id(("option", index))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded_lg()
            .border_1()
            .bg(rgba(0xFFFFFF0D))
            .border_color(rgba(0xFFFFFF1C))
            .hover(|style| style.bg(rgba(0x5B9BFF2E)).border_color(rgba(0x5B9BFFAA)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.finish(CardOutcome::Option(id.clone()), cx);
            }))
            .child(
                div()
                    .flex_none()
                    .px_1p5()
                    .rounded_sm()
                    .bg(rgba(0xFFFFFF1A))
                    .text_xs()
                    .text_color(rgb(0xD8E4FF))
                    .child(SharedString::from(option.id.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .text_xs()
                    .text_color(rgb(0xE6EAF0))
                    .child(SharedString::from(option.label.clone()))
                    .when_some(option.description.clone(), |text, description| {
                        text.child(
                            div()
                                .text_color(rgb(0x8D96A5))
                                .child(SharedString::from(description)),
                        )
                    }),
            )
    }

    fn render_input(&self, active: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (text, color) = if self.input_text.is_empty() {
            ("Click here and type a reply...".to_string(), 0x6E7787)
        } else {
            (format!("{}|", self.input_text), 0xFFFFFF)
        };
        div()
            .id("input")
            .cursor_text()
            .w_full()
            .min_h(px(34.0))
            .px_2p5()
            .py_1p5()
            .rounded_lg()
            .bg(rgba(0x0C0E13CC))
            .border_1()
            .border_color(if active {
                rgba(0x5B9BFFCC)
            } else {
                rgba(0xFFFFFF1F)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus_handle.focus(window, cx)),
            )
            .text_xs()
            .text_color(rgb(color))
            .child(SharedString::from(text))
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> Div {
        let can_send = !self.input_text.trim().is_empty();
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("view")
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .bg(rgba(0xFFFFFF14))
                    .border_1()
                    .border_color(rgba(0xFFFFFF22))
                    .text_xs()
                    .text_color(rgb(0xDCE3EE))
                    .hover(|style| style.bg(rgba(0xFFFFFF24)))
                    .on_click(cx.listener(|this, _, _, cx| this.finish(CardOutcome::View, cx)))
                    .child("View"),
            )
            .when(self.accepts_text(), |footer| {
                footer.child(
                    div()
                        .id("send")
                        .px_3()
                        .py_1()
                        .rounded_lg()
                        .text_xs()
                        .map(|button| {
                            if can_send {
                                button
                                    .cursor_pointer()
                                    .bg(rgb(0x3B82F6))
                                    .text_color(rgb(0xFFFFFF))
                                    .hover(|style| style.bg(rgb(0x2563EB)))
                            } else {
                                button.bg(rgba(0x3B82F644)).text_color(rgb(0x9FB8E6))
                            }
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.submit_text(cx)))
                        .child("Send"),
                )
            })
    }
}

impl Focusable for CardView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active();
        div()
            .id("clink-card")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .gap_2()
            .p_4()
            .rounded_xl()
            .bg(rgba(0x16181EF0))
            .border_1()
            .border_color(if active {
                rgba(0x5B9BFFCC)
            } else {
                rgba(0xFFFFFF26)
            })
            .text_color(rgb(0xF3F5F8))
            .child(self.render_header(cx))
            .child(self.render_body(active, cx))
            .child(self.render_footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_grows_with_content() {
        let ask = |question: &str, options: usize| {
            CardContent::Ask(AskRequest {
                request_id: "1".into(),
                question: question.into(),
                options: (0..options)
                    .map(|index| AskOption {
                        id: index.to_string(),
                        label: "Option".into(),
                        description: None,
                    })
                    .collect(),
                allow_free_text: false,
                context: None,
                origin: OriginInfo::default(),
            })
            .estimated_height()
        };
        assert!(ask("Short?", 3) > ask("Short?", 2));
        assert!(ask(&"long ".repeat(40), 2) > ask("Short?", 2));
    }

    #[test]
    fn wrapping_counts_explicit_and_soft_breaks() {
        assert_eq!(wrapped_lines("", 10), 1.0);
        assert_eq!(wrapped_lines("0123456789", 10), 1.0);
        assert_eq!(wrapped_lines("0123456789a\nb", 10), 3.0);
    }
}
