use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Render, SharedString, Styled, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point, px, rgb, rgba,
    size,
};

use crate::config::Corner;
use crate::platform::FullscreenState;
use crate::protocol::OriginInfo;

const DEMO_CARD_WIDTH_PX: f32 = 380.0;
const DEMO_CARD_HEIGHT_PX: f32 = 276.0;

/// Stacked overlay card UI rendered with `gpui`.
pub struct OverlayUi;

struct DemoCardView {
    focus_handle: FocusHandle,
    origin: OriginInfo,
    fullscreen_state: FullscreenState,
    input_text: String,
    input_focused: bool,
}

impl DemoCardView {
    fn new(
        origin: OriginInfo,
        fullscreen_state: FullscreenState,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            origin,
            fullscreen_state,
            input_text: String::new(),
            input_focused: false,
        }
    }

    fn submit_option(&mut self, option_id: String, cx: &mut Context<Self>) {
        eprintln!(
            "clink demo answered: option={:?}, text=None",
            Some(option_id)
        );
        cx.quit();
    }

    fn submit_text(&mut self, cx: &mut Context<Self>) {
        let trimmed = self.input_text.trim();
        if trimmed.is_empty() {
            return;
        }
        eprintln!("clink demo answered: option=None, text={:?}", Some(trimmed));
        cx.quit();
    }

    fn view_origin(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        let focused = crate::platform::windows::focus_origin_window(&self.origin);
        #[cfg(not(target_os = "windows"))]
        let focused = false;

        eprintln!(
            "clink demo deferred: reason=view, origin_focused={focused}, origin={:?}",
            self.origin
        );
        cx.quit();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        eprintln!("clink demo deferred: reason=dismissed");
        cx.quit();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.dismiss(cx);
                return;
            }
            "enter" => {
                self.submit_text(cx);
                return;
            }
            "backspace" => {
                self.input_text.pop();
                cx.notify();
                return;
            }
            _ => {}
        }

        if !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.alt
        {
            if let Some(ch) = &event.keystroke.key_char {
                if !ch.chars().any(|c| c.is_control()) {
                    self.input_text.push_str(ch);
                    self.input_focused = true;
                    cx.notify();
                }
            }
        }
    }

    fn origin_badge(&self) -> String {
        match (&self.origin.app_name, &self.origin.source_label) {
            (Some(app), Some(src)) => format!("{app} · {src}"),
            (Some(app), None) => app.clone(),
            (None, Some(src)) => src.clone(),
            (None, None) => "clink demo".to_string(),
        }
    }
}

impl Focusable for DemoCardView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DemoCardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_focused = self.focus_handle.is_focused(window);
        let origin_badge = self.origin_badge();
        let fullscreen_badge = match self.fullscreen_state {
            FullscreenState::Normal => "Desktop / Borderless",
            FullscreenState::ExclusiveFullscreen => "Exclusive Fullscreen",
        };
        let can_send = !self.input_text.trim().is_empty();

        let options = [
            ("A", "Continue with this design"),
            ("B", "Adjust overlay behavior first"),
        ];

        div()
            .id("clink-demo-card")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .p_4()
            .rounded_xl()
            .bg(rgba(0x16181EF0))
            .border_1()
            .border_color(if is_focused {
                rgba(0x5B9BFFCC)
            } else {
                rgba(0xFFFFFF26)
            })
            .text_color(rgb(0xF3F5F8))
            .child(
                // Header: origin badge + Close (x)
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(rgba(0x5B9BFF2A))
                                    .text_xs()
                                    .text_color(rgb(0x9BC2FF))
                                    .child(SharedString::from(origin_badge)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x8D96A5))
                                    .child(fullscreen_badge),
                            ),
                    )
                    .child(
                        div()
                            .id("close-btn")
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(0x9AA3B2))
                            .hover(|s| s.bg(rgba(0xFFFFFF18)).text_color(rgb(0xFFFFFF)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.dismiss(cx)),
                            )
                            .child("✕"),
                    ),
            )
            .child(
                // Question + Options + Input
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xF3F5F8))
                            .child("Clink overlay spike: click to type or pick an option without losing your game."),
                    )
                    .child(div().flex().flex_col().gap_1p5().children(options.into_iter().map(
                        |(id, label)| {
                            let id_owned = id.to_string();
                            div()
                                .id(SharedString::from(format!("opt-{id}")))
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
                                .hover(|s| {
                                    s.bg(rgba(0x5B9BFF2E)).border_color(rgba(0x5B9BFFAA))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.submit_option(id_owned.clone(), cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(rgba(0xFFFFFF1A))
                                        .text_xs()
                                        .text_color(rgb(0xD8E4FF))
                                        .child(id),
                                )
                                .child(div().text_xs().text_color(rgb(0xE6EAF0)).child(label))
                        },
                    )))
                    .child(
                        // Text input box
                        div()
                            .id("text-input-box")
                            .cursor_text()
                            .w_full()
                            .min_h(px(34.0))
                            .px_2p5()
                            .py_1p5()
                            .rounded_lg()
                            .bg(rgba(0x0C0E13CC))
                            .border_1()
                            .border_color(if is_focused || self.input_focused {
                                rgba(0x5B9BFFCC)
                            } else {
                                rgba(0xFFFFFF1F)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.input_focused = true;
                                    this.focus_handle.focus(window, cx);
                                    cx.notify();
                                }),
                            )
                            .child(if self.input_text.is_empty() {
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x6E7787))
                                    .child("Click here and type a custom reply...")
                            } else {
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xFFFFFF))
                                    .child(SharedString::from(format!("{}|", self.input_text)))
                            }),
                    ),
            )
            .child(
                // Footer actions: View + Send
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("view-btn")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_lg()
                            .bg(rgba(0xFFFFFF14))
                            .border_1()
                            .border_color(rgba(0xFFFFFF22))
                            .text_xs()
                            .text_color(rgb(0xDCE3EE))
                            .hover(|s| s.bg(rgba(0xFFFFFF24)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.view_origin(cx)),
                            )
                            .child("View"),
                    )
                    .child(
                        div()
                            .id("send-btn")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_lg()
                            .bg(if can_send {
                                rgb(0x3B82F6)
                            } else {
                                rgba(0x3B82F644)
                            })
                            .text_xs()
                            .text_color(if can_send {
                                rgb(0xFFFFFF)
                            } else {
                                rgb(0x9FB8E6)
                            })
                            .hover(|s| if can_send { s.bg(rgb(0x2563EB)) } else { s })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if can_send {
                                        this.submit_text(cx);
                                    }
                                }),
                            )
                            .child("Send"),
                    ),
            )
    }
}

/// Launch a standalone topmost no-focus overlay preview card anchored to `corner`.
pub fn run_demo(corner: Corner) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let origin = crate::platform::windows::detect_origin();
    #[cfg(not(target_os = "windows"))]
    let origin = OriginInfo::default();

    #[cfg(target_os = "windows")]
    let fullscreen_state = crate::platform::windows::query_fullscreen_state();
    #[cfg(not(target_os = "windows"))]
    let fullscreen_state = FullscreenState::Normal;

    gpui_platform::application().run(move |cx: &mut App| {
        let initial_bounds = corner_window_bounds(cx, corner, DEMO_CARD_WIDTH_PX, DEMO_CARD_HEIGHT_PX);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(initial_bounds)),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let origin_clone = origin.clone();
        let open_task = cx.open_window(options, move |window, cx| {
            #[cfg(target_os = "windows")]
            configure_native_overlay(window, corner);

            cx.new(|cx| DemoCardView::new(origin_clone, fullscreen_state, cx))
        });
        cx.spawn(async move |_| {
            if let Err(err) = open_task.await {
                eprintln!("failed to open overlay demo window: {err}");
            }
        })
        .detach();
    });

    Ok(())
}

#[cfg(target_os = "windows")]
fn configure_native_overlay(window: &Window, corner: Corner) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) {
        if let RawWindowHandle::Win32(win32) = handle.as_raw() {
            let scale = window.scale_factor();
            let width_phys = (DEMO_CARD_WIDTH_PX * scale).round() as i32;
            let height_phys = (DEMO_CARD_HEIGHT_PX * scale).round() as i32;
            let hwnd = win32.hwnd.get();
            if let Err(err) = crate::platform::windows::configure_overlay_window(
                hwnd,
                corner,
                width_phys,
                height_phys,
            ) {
                eprintln!("warning: failed to configure native overlay HWND: {err}");
            }
        }
    }
}

fn corner_window_bounds(cx: &App, corner: Corner, width: f32, height: f32) -> Bounds<gpui::Pixels> {
    let margin = px(16.0);
    let card_size = size(px(width), px(height));

    let Some(display) = cx.primary_display() else {
        return Bounds::new(point(margin, margin), card_size);
    };

    let visible = display.visible_bounds();
    let x = match corner {
        Corner::TopRight | Corner::BottomRight => visible.right() - card_size.width - margin,
        Corner::TopLeft | Corner::BottomLeft => visible.left() + margin,
    };
    let y = match corner {
        Corner::TopRight | Corner::TopLeft => visible.top() + margin,
        Corner::BottomRight | Corner::BottomLeft => visible.bottom() - card_size.height - margin,
    };

    Bounds::new(point(x.max(visible.left()), y.max(visible.top())), card_size)
}
