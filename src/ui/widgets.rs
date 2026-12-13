//! Colors and small building blocks shared by the cards and the settings window.

use gpui::{
    Div, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful, Styled,
    div, prelude::FluentBuilder, px, rgb, rgba,
};

pub const BACKGROUND: u32 = 0x16181E;
pub const SURFACE: u32 = 0x1E2129;
pub const TEXT: u32 = 0xF3F5F8;
pub const MUTED: u32 = 0x9AA3B2;
pub const SUBTLE: u32 = 0x8D96A5;
pub const ACCENT: u32 = 0x3B82F6;
pub const ACCENT_HOVER: u32 = 0x2563EB;
pub const ACCENT_TEXT: u32 = 0x9BC2FF;
pub const SUCCESS_TEXT: u32 = 0x6EE7B7;
pub const WARNING_TEXT: u32 = 0xFBBF24;

/// A clickable button; `primary` ones are filled with the accent color.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px_3()
        .py_1()
        .rounded_lg()
        .text_xs()
        .map(|button| {
            if primary {
                button
                    .bg(rgb(ACCENT))
                    .text_color(rgb(0xFFFFFF))
                    .hover(|style| style.bg(rgb(ACCENT_HOVER)))
            } else {
                button
                    .bg(rgba(0xFFFFFF14))
                    .border_1()
                    .border_color(rgba(0xFFFFFF22))
                    .text_color(rgb(0xDCE3EE))
                    .hover(|style| style.bg(rgba(0xFFFFFF24)))
            }
        })
        .child(label.into())
}

/// An on/off switch.
pub fn toggle(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .w(px(34.0))
        .h(px(20.0))
        .rounded_full()
        .p(px(2.0))
        .flex()
        .when(on, |track| track.justify_end())
        .bg(if on { rgb(ACCENT) } else { rgb(0x3A3F4B) })
        .child(div().size(px(16.0)).rounded_full().bg(rgb(0xFFFFFF)))
}

/// One choice of a group where exactly one is selected.
pub fn choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px_2p5()
        .py_1()
        .rounded_md()
        .text_xs()
        .border_1()
        .map(|choice| {
            if selected {
                choice
                    .bg(rgba(0x3B82F633))
                    .border_color(rgba(0x5B9BFFCC))
                    .text_color(rgb(0xFFFFFF))
            } else {
                choice
                    .bg(rgba(0xFFFFFF0A))
                    .border_color(rgba(0xFFFFFF1C))
                    .text_color(rgb(0xDCE3EE))
                    .hover(|style| style.bg(rgba(0xFFFFFF18)))
            }
        })
        .child(label.into())
}

/// A labeled row: title and description on the left, `control` on the right.
pub fn row(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_4()
        .py_2()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().text_color(rgb(TEXT)).child(title.into()))
                .when_some(description, |text, description| {
                    text.child(div().text_xs().text_color(rgb(SUBTLE)).child(description))
                }),
        )
        .child(control)
}

/// A rounded panel grouping related rows.
pub fn panel() -> Div {
    div()
        .flex()
        .flex_col()
        .px_4()
        .py_2()
        .rounded_xl()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgba(0xFFFFFF14))
}

/// Monospaced text that can be copied, such as a command.
pub fn code(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py_1p5()
        .rounded_md()
        .bg(rgba(0x0000004D))
        .border_1()
        .border_color(rgba(0xFFFFFF14))
        .font_family("Consolas")
        .text_xs()
        .text_color(rgb(0xDCE3EE))
        .child(text.into())
}
