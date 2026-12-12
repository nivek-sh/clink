//! A single overlay card: either a question (`ask`) or a completion notice (`notify_done`).

use gpui::{
    AppContext, Bounds, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, prelude::FluentBuilder,
    px, rgb, rgba, size,
};

use super::text_field::{TextField, TextFieldEvent};
use super::{CardOutcome, finish_card, report_height};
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
}

pub(super) struct CardView {
    content: CardContent,
    focus_handle: FocusHandle,
    /// Present when the question accepts a free-text answer.
    input: Option<Entity<TextField>>,
    body_scroll: ScrollHandle,
    /// Cards that do not fit on screen, announced by the last visible one.
    waiting: usize,
}

impl CardView {
    pub(super) fn new(content: CardContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = match &content {
            CardContent::Ask(request) if request.shows_text_input() => {
                let input = cx.new(TextField::new);
                cx.subscribe(&input, Self::handle_input_event).detach();
                Some(input)
            }
            _ => None,
        };
        // Focus within the window only: typing works as soon as the user clicks the card, but the
        // window itself is never activated here.
        let focus_handle = cx.focus_handle();
        match &input {
            Some(input) => input.focus_handle(cx).focus(window, cx),
            None => focus_handle.focus(window, cx),
        }

        // Alt+F4 and friends must resolve the request instead of leaving the agent waiting.
        let id = content.request_id().to_string();
        window.on_window_should_close(cx, move |_, cx| {
            finish_card(&id, CardOutcome::Dismissed, cx);
            false
        });

        Self {
            content,
            focus_handle,
            input,
            body_scroll: ScrollHandle::new(),
            waiting: 0,
        }
    }

    pub(super) fn set_waiting(&mut self, waiting: usize, cx: &mut Context<Self>) {
        if self.waiting != waiting {
            self.waiting = waiting;
            cx.notify();
        }
    }

    fn finish(&self, outcome: CardOutcome, cx: &mut Context<Self>) {
        finish_card(self.content.request_id(), outcome, cx);
    }

    fn submit_text(&self, cx: &mut Context<Self>) {
        let Some(input) = &self.input else {
            return;
        };
        let text = input.read(cx).text().trim().to_string();
        if !text.is_empty() {
            self.finish(CardOutcome::Text(text), cx);
        }
    }

    fn handle_input_event(
        &mut self,
        _: Entity<TextField>,
        event: &TextFieldEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Submitted => self.submit_text(cx),
            TextFieldEvent::Changed => {
                // The input is the last thing in the body; keep it in view while it grows.
                self.body_scroll.scroll_to_bottom();
                cx.notify();
            }
        }
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.finish(CardOutcome::Dismissed, cx);
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let origin = self.content.origin();
        let badge = match (&origin.app_name, &origin.source_label) {
            (Some(app), Some(source)) => format!("{app} · {source}"),
            (Some(name), None) | (None, Some(name)) => name.clone(),
            (None, None) => "AI agent".to_string(),
        };
        let done = matches!(self.content, CardContent::Done(_));

        div()
            .flex()
            .items_center()
            .flex_none()
            .gap_2()
            .when(done, |header| {
                header.child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(rgba(0x34D3992A))
                        .text_xs()
                        .text_color(rgb(0x6EE7B7))
                        .child("✓ Done"),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(rgba(0x5B9BFF2A))
                    .text_xs()
                    .text_color(rgb(0x9BC2FF))
                    .truncate()
                    .child(SharedString::from(badge)),
            )
            .child(div().flex_1())
            .when(self.waiting > 0, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(0x9AA3B2))
                        .child(SharedString::from(format!("+{} more", self.waiting))),
                )
            })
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

    fn render_body(&self, cx: &mut Context<Self>) -> Div {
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
                .children(self.input.clone()),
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

    fn render_footer(&self, cx: &mut Context<Self>) -> Div {
        let can_send = self
            .input
            .as_ref()
            .map(|input| !input.read(cx).text().trim().is_empty());
        div()
            .flex()
            .flex_none()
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
            .when_some(can_send, |footer, can_send| {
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

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = window.is_window_active();
        div()
            .id("clink-card")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .relative()
            .size_full()
            .flex()
            .flex_col()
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
            .child(
                div()
                    .id("body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.body_scroll)
                    .child(self.render_body(cx)),
            )
            .child(self.render_footer(cx))
            .child(self.render_measurement())
    }
}

impl CardView {
    /// Invisible layer that reports the height the card needs to show its whole body, and draws a
    /// scroll indicator while it has less than that.
    fn render_measurement(&self) -> impl IntoElement + use<> {
        let id = self.content.request_id().to_string();
        let scroll = self.body_scroll.clone();
        canvas(
            |_, _, _| {},
            move |card, (), window, cx| {
                let Some(content) = scroll.bounds_for_item(0) else {
                    return;
                };
                let content_height = content.size.height;
                let body = scroll.bounds();
                let chrome = window.viewport_size().height - body.size.height;
                report_height(&id, (chrome + content_height).into(), cx);

                let overflow = scroll.max_offset().y;
                if overflow > px(1.0) {
                    let thumb_height = body.size.height * (body.size.height / content_height);
                    let progress = -scroll.offset().y / overflow;
                    let top = body.top() + (body.size.height - thumb_height) * progress;
                    let thumb = Bounds::new(
                        point(card.right() - px(8.0), top),
                        size(px(4.0), thumb_height),
                    );
                    window.paint_quad(fill(thumb, rgba(0xFFFFFF40)).corner_radii(px(2.0)));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}
