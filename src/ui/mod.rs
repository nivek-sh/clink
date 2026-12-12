//! Overlay host: turns [`UiCommand`]s into stacked, topmost, non-activating card windows.

mod card;

use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Global, QuitMode, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use tokio::sync::{mpsc, oneshot};

use self::card::{CardContent, CardView};
use crate::config::{Config, Corner};
use crate::protocol::{
    AskOption, AskRequest, AskResponse, DeferReason, NotifyDoneRequest, OriginInfo,
};

const CARD_WIDTH: f32 = 380.0;
const SCREEN_MARGIN: f32 = 16.0;
const CARD_GAP: f32 = 12.0;
/// Time for resolved requests to reach their clients before the process exits.
const QUIT_GRACE: Duration = Duration::from_millis(200);

/// Instructions sent to the overlay from the daemon's pipe server and tray.
#[derive(Debug)]
pub enum UiCommand {
    /// Show a question card that stays until it resolves `reply` or is removed.
    ShowAsk {
        request: AskRequest,
        reply: oneshot::Sender<AskResponse>,
    },
    /// Show a completion notice that closes itself after `timeout`.
    ShowDone {
        request: NotifyDoneRequest,
        timeout: Duration,
    },
    /// Remove a card whose client went away.
    Remove { request_id: String },
    /// Apply new human-only settings to the cards already on screen.
    ConfigChanged(Config),
    /// Close every card and exit the overlay loop.
    Quit,
}

/// How the user closed a card.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CardOutcome {
    Option(String),
    Text(String),
    View,
    Dismissed,
}

impl From<CardOutcome> for AskResponse {
    fn from(outcome: CardOutcome) -> Self {
        match outcome {
            CardOutcome::Option(id) => Self::Answered {
                selected_option: Some(id),
                text: None,
            },
            CardOutcome::Text(text) => Self::Answered {
                selected_option: None,
                text: Some(text),
            },
            CardOutcome::View => Self::Deferred {
                reason: DeferReason::View,
            },
            CardOutcome::Dismissed => Self::Deferred {
                reason: DeferReason::Dismissed,
            },
        }
    }
}

struct Card {
    id: String,
    /// Logical height, used to position the cards stacked after this one.
    height: f32,
    origin: OriginInfo,
    /// Present on question cards only.
    reply: Option<oneshot::Sender<AskResponse>>,
    /// `None` until the window has finished opening.
    window: Option<CardWindow>,
}

#[derive(Clone, Copy)]
struct CardWindow {
    handle: AnyWindowHandle,
    hwnd: Option<isize>,
}

/// Cards on screen, ordered from the configured corner outwards.
struct Overlay {
    corner: Corner,
    cards: Vec<Card>,
}

impl Global for Overlay {}

/// Run the overlay event loop on the current (main) thread until [`UiCommand::Quit`].
pub fn run_overlay(corner: Corner, mut commands: mpsc::UnboundedReceiver<UiCommand>) {
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            cx.set_global(Overlay {
                corner,
                cards: Vec::new(),
            });
            cx.spawn(async move |cx| {
                while let Some(command) = commands.recv().await {
                    if matches!(command, UiCommand::Quit) {
                        break;
                    }
                    cx.update(|cx| handle_command(command, cx));
                }
                cx.update(close_all);
                cx.background_executor().timer(QUIT_GRACE).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

fn handle_command(command: UiCommand, cx: &mut App) {
    match command {
        UiCommand::ShowAsk { request, reply } => {
            open_card(CardContent::Ask(request), Some(reply), cx);
        }
        UiCommand::ShowDone { request, timeout } => {
            let id = request.request_id.clone();
            open_card(CardContent::Done(request), None, cx);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(timeout).await;
                cx.update(|cx| {
                    take_card(&id, cx);
                });
            })
            .detach();
        }
        UiCommand::Remove { request_id } => {
            take_card(&request_id, cx);
        }
        UiCommand::ConfigChanged(config) => {
            cx.global_mut::<Overlay>().corner = config.position;
            if config.enabled {
                relayout(cx);
            } else {
                close_all(cx);
            }
        }
        UiCommand::Quit => close_all(cx),
    }
}

fn open_card(content: CardContent, reply: Option<oneshot::Sender<AskResponse>>, cx: &mut App) {
    let id = content.request_id().to_string();
    let height = content.estimated_height();
    let overlay = cx.global_mut::<Overlay>();
    let corner = overlay.corner;
    let offset = overlay
        .cards
        .iter()
        .map(|card| card.height + CARD_GAP)
        .sum();
    overlay.cards.push(Card {
        id: id.clone(),
        height,
        origin: content.origin().clone(),
        reply,
        window: None,
    });

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(card_bounds(
            cx, corner, height, offset,
        ))),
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

    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| CardView::new(content, window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| match opened {
            Ok(handle) => {
                let window = CardWindow {
                    handle: handle.into(),
                    hwnd: handle
                        .update(cx, |_, window, _| prepare_native_window(window))
                        .ok()
                        .flatten(),
                };
                let cards = &mut cx.global_mut::<Overlay>().cards;
                match cards.iter_mut().find(|card| card.id == id) {
                    Some(card) => {
                        card.window = Some(window);
                        relayout(cx);
                    }
                    // Removed while its window was still opening.
                    None => close_window(window, cx),
                }
            }
            Err(err) => {
                eprintln!("clink: failed to open card window: {err:#}");
                // Without a card the agent must not wait; let it ask natively instead.
                if let Some(reply) = take_card(&id, cx).and_then(|card| card.reply) {
                    let _ = reply.send(AskResponse::Disabled);
                }
            }
        });
    })
    .detach();
}

/// Resolve and close a card after a user action.
///
/// Deferred because card listeners run while their own window is borrowed.
fn finish_card(id: &str, outcome: CardOutcome, cx: &mut App) {
    let id = id.to_string();
    cx.defer(move |cx| {
        // Switch windows before closing the card: only the foreground process may hand focus over.
        #[cfg(target_os = "windows")]
        if outcome == CardOutcome::View {
            let overlay = cx.global::<Overlay>();
            if let Some(card) = overlay.cards.iter().find(|card| card.id == id) {
                crate::platform::windows::focus_origin_window(&card.origin);
            }
        }
        if let Some(reply) = take_card(&id, cx).and_then(|card| card.reply) {
            let _ = reply.send(outcome.into());
        }
    });
}

/// Remove a card from the stack, close its window and pull the remaining cards together.
fn take_card(id: &str, cx: &mut App) -> Option<Card> {
    let cards = &mut cx.global_mut::<Overlay>().cards;
    let index = cards.iter().position(|card| card.id == id)?;
    let card = cards.remove(index);
    if let Some(window) = card.window {
        close_window(window, cx);
    }
    relayout(cx);
    Some(card)
}

/// Close every card, telling waiting agents to fall back to their native prompt.
fn close_all(cx: &mut App) {
    for card in std::mem::take(&mut cx.global_mut::<Overlay>().cards) {
        if let Some(reply) = card.reply {
            let _ = reply.send(AskResponse::Disabled);
        }
        if let Some(window) = card.window {
            close_window(window, cx);
        }
    }
}

fn close_window(window: CardWindow, cx: &mut App) {
    let _ = window
        .handle
        .update(cx, |_, window, _| window.remove_window());
}

/// Style the native window as an overlay and return its handle.
#[cfg(target_os = "windows")]
fn prepare_native_window(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = <Window as HasWindowHandle>::window_handle(window).ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    let hwnd = win32.hwnd.get();
    if let Err(err) = crate::platform::windows::configure_overlay_window(hwnd) {
        eprintln!("clink: failed to configure overlay window: {err}");
    }
    Some(hwnd)
}

#[cfg(not(target_os = "windows"))]
fn prepare_native_window(_window: &Window) -> Option<isize> {
    None
}

/// Re-stack all cards from the configured corner.
#[cfg(target_os = "windows")]
fn relayout(cx: &mut App) {
    use crate::platform::windows::{
        compute_corner_position, overlay_client_size, place_overlay_window, primary_work_area,
        window_scale,
    };

    // Moving a window re-enters gpui through its window procedure, so do it from a task that is
    // not holding the app borrowed.
    cx.spawn(async move |cx| {
        let (corner, cards) = cx.update(|cx| {
            let overlay = cx.global::<Overlay>();
            let cards: Vec<_> = overlay
                .cards
                .iter()
                .map(|card| (card.window.and_then(|window| window.hwnd), card.height))
                .collect();
            (overlay.corner, cards)
        });

        let work_area = primary_work_area();
        let mut offset = 0.0;
        for (hwnd, height) in cards {
            if let Some(hwnd) = hwnd {
                let scale = window_scale(hwnd);
                let physical = |logical: f32| (logical * scale).round() as i32;
                let (card_width, card_height) = overlay_client_size(hwnd);
                let (x, y) = compute_corner_position(
                    work_area,
                    corner,
                    card_width,
                    card_height,
                    physical(SCREEN_MARGIN),
                    physical(offset),
                );
                place_overlay_window(hwnd, x, y);
            }
            offset += height + CARD_GAP;
        }
    })
    .detach();
}

#[cfg(not(target_os = "windows"))]
fn relayout(_cx: &mut App) {}

/// Initial bounds for a card, so its window appears in place instead of jumping there.
fn card_bounds(cx: &App, corner: Corner, height: f32, offset: f32) -> Bounds<gpui::Pixels> {
    let margin = px(SCREEN_MARGIN);
    let card_size = size(px(CARD_WIDTH), px(height));
    let Some(display) = cx.primary_display() else {
        return Bounds::new(point(margin, margin), card_size);
    };

    let visible = display.visible_bounds();
    let x = match corner {
        Corner::TopRight | Corner::BottomRight => visible.right() - card_size.width - margin,
        Corner::TopLeft | Corner::BottomLeft => visible.left() + margin,
    };
    let y = match corner {
        Corner::TopRight | Corner::TopLeft => visible.top() + margin + px(offset),
        Corner::BottomRight | Corner::BottomLeft => {
            visible.bottom() - card_size.height - margin - px(offset)
        }
    };
    Bounds::new(
        point(x.max(visible.left()), y.max(visible.top())),
        card_size,
    )
}

/// Show one sample question card at `corner`, print the answer to stderr and exit.
pub fn run_demo(corner: Corner) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let origin = crate::platform::windows::detect_origin();
    #[cfg(not(target_os = "windows"))]
    let origin = OriginInfo::default();

    let option = |id: &str, label: &str| AskOption {
        id: id.to_string(),
        label: label.to_string(),
        description: None,
    };
    let request = AskRequest {
        request_id: "demo".to_string(),
        question: "This is a clink question card. Pick an option or type your own answer."
            .to_string(),
        options: vec![
            option("A", "Looks good, continue"),
            option("B", "Change something first"),
        ],
        allow_free_text: true,
        context: None,
        origin,
    };

    let (commands, receiver) = mpsc::unbounded_channel();
    let (reply, answer) = oneshot::channel();
    commands
        .send(UiCommand::ShowAsk { request, reply })
        .map_err(|err| err.to_string())?;
    let waiter = std::thread::spawn(move || {
        if let Ok(answer) = answer.blocking_recv() {
            eprintln!("clink demo: {answer:?}");
        }
        let _ = commands.send(UiCommand::Quit);
    });

    run_overlay(corner, receiver);
    waiter
        .join()
        .map_err(|_| "demo reply thread panicked".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_map_to_protocol_responses() {
        assert_eq!(
            AskResponse::from(CardOutcome::Option("A".into())),
            AskResponse::Answered {
                selected_option: Some("A".into()),
                text: None
            }
        );
        assert_eq!(
            AskResponse::from(CardOutcome::Text("hi".into())),
            AskResponse::Answered {
                selected_option: None,
                text: Some("hi".into())
            }
        );
        assert_eq!(
            AskResponse::from(CardOutcome::View),
            AskResponse::Deferred {
                reason: DeferReason::View
            }
        );
        assert_eq!(
            AskResponse::from(CardOutcome::Dismissed),
            AskResponse::Deferred {
                reason: DeferReason::Dismissed
            }
        );
    }
}
