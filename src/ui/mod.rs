//! Overlay host: turns [`UiCommand`]s into stacked, topmost, non-activating card windows.

mod card;
mod settings;
mod text_field;
mod widgets;

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, Global, QuitMode, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use tokio::sync::{mpsc, oneshot};

use self::card::{CardContent, CardView};
use crate::config::{Config, ConfigStore, Corner, MonitorChoice};
use crate::daemon::state::DaemonState;
use crate::protocol::{
    AskOption, AskRequest, AskResponse, DeferReason, NotifyDoneRequest, OriginInfo,
};

const CARD_WIDTH: f32 = 380.0;
const SCREEN_MARGIN: f32 = 16.0;
const CARD_GAP: f32 = 12.0;
/// Height a card is laid out with before its content has been measured.
const INITIAL_CARD_HEIGHT: f32 = 160.0;
/// How often the remaining time of completion notices is updated.
const COUNTDOWN_TICK: Duration = Duration::from_millis(100);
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
    /// Show a completion notice that closes itself after being visible for `timeout`.
    ShowDone {
        request: NotifyDoneRequest,
        timeout: Duration,
    },
    /// Remove a card whose client went away.
    Remove { request_id: String },
    /// Apply new human-only settings to the cards already on screen.
    ConfigChanged(Config),
    /// Show the settings window, with a welcome message the first time clink runs.
    OpenSettings { welcome: bool },
    /// Close every card and exit the overlay loop.
    Quit,
}

/// What the settings window works with; absent in `clink demo`.
#[derive(Clone)]
pub struct OverlayServices {
    pub config: ConfigStore,
    pub state: Arc<DaemonState>,
    /// The overlay's own command channel, e.g. to show a test notification.
    pub ui: mpsc::UnboundedSender<UiCommand>,
}

impl Global for OverlayServices {}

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
    /// Logical height needed to show the whole card, as measured by its view.
    height: f32,
    origin: OriginInfo,
    /// Present on question cards only.
    reply: Option<oneshot::Sender<AskResponse>>,
    /// `None` until the window has finished opening.
    window: Option<CardWindow>,
    /// False while the card waits for space on screen.
    visible: bool,
}

#[derive(Clone, Copy)]
struct CardWindow {
    handle: WindowHandle<CardView>,
    hwnd: Option<isize>,
}

/// Open cards, oldest first, ordered from the configured corner outwards.
struct Overlay {
    corner: Corner,
    monitor: MonitorChoice,
    /// Monitor the current stack of cards is on, chosen when its first card appeared so the
    /// cards do not follow the pointer around.
    anchor: Option<String>,
    cards: Vec<Card>,
}

impl Global for Overlay {}

impl Overlay {
    fn card(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|card| card.id == id)
    }
}

/// Run the overlay event loop on the current (main) thread until [`UiCommand::Quit`].
pub fn run_overlay(
    config: Config,
    services: Option<OverlayServices>,
    mut commands: mpsc::UnboundedReceiver<UiCommand>,
) {
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "windows")]
            crate::platform::windows::track_foreground_window();
            cx.set_global(Overlay {
                corner: config.position,
                monitor: config.monitor.clone(),
                anchor: None,
                cards: Vec::new(),
            });
            if let Some(services) = services {
                cx.set_global(services);
            }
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
            start_countdown(id, timeout, cx);
        }
        UiCommand::Remove { request_id } => {
            return_focus(&request_id, cx);
            take_card(&request_id, cx);
        }
        UiCommand::ConfigChanged(config) => apply_config(&config, cx),
        UiCommand::OpenSettings { welcome } => settings::open(welcome, cx),
        UiCommand::Quit => close_all(cx),
    }
}

/// Apply new settings to the cards on screen.
fn apply_config(config: &Config, cx: &mut App) {
    let overlay = cx.global_mut::<Overlay>();
    overlay.corner = config.position;
    if overlay.monitor != config.monitor {
        overlay.monitor = config.monitor.clone();
        overlay.anchor = None;
    }
    if config.enabled {
        relayout(cx);
    } else {
        close_all(cx);
    }
}

fn open_card(content: CardContent, reply: Option<oneshot::Sender<AskResponse>>, cx: &mut App) {
    let id = content.request_id().to_string();
    cx.global_mut::<Overlay>().cards.push(Card {
        id: id.clone(),
        height: INITIAL_CARD_HEIGHT,
        origin: content.origin().clone(),
        reply,
        window: None,
        visible: false,
    });

    // Opened hidden: `relayout` shows the window once its content has been measured.
    let origin = cx
        .primary_display()
        .map_or(point(px(0.0), px(0.0)), |display| {
            display.visible_bounds().origin
        });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            origin,
            size(px(CARD_WIDTH), px(INITIAL_CARD_HEIGHT)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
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
                    handle,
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

/// Close a notice once it has been visible for `timeout`.
///
/// The countdown pauses while the pointer is over any card: closing one moves the others, which
/// must not happen under the user's cursor. It also pauses while a game runs in exclusive
/// fullscreen, which hides every card, so the notice is still there when the user comes back.
fn start_countdown(id: String, timeout: Duration, cx: &mut App) {
    /// Checking for fullscreen on every tick would be wasteful.
    const FULLSCREEN_CHECK_EVERY: u32 = 5;
    let mut remaining = timeout;
    let mut ticks = 0;
    let mut fullscreen = false;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(COUNTDOWN_TICK).await;
            if ticks % FULLSCREEN_CHECK_EVERY == 0 {
                fullscreen = is_exclusive_fullscreen();
            }
            ticks += 1;
            let running = cx.update(|cx| {
                let overlay = cx.global::<Overlay>();
                let Some(card) = overlay.card(&id) else {
                    return false;
                };
                if !card.visible || fullscreen || pointer_over_cards(overlay) {
                    return true;
                }
                remaining = remaining.saturating_sub(COUNTDOWN_TICK);
                if remaining.is_zero() {
                    return_focus(&id, cx);
                    take_card(&id, cx);
                }
                !remaining.is_zero()
            });
            if !running {
                break;
            }
        }
    })
    .detach();
}

#[cfg(target_os = "windows")]
fn is_exclusive_fullscreen() -> bool {
    use crate::platform::{FullscreenState, windows::query_fullscreen_state};
    query_fullscreen_state() == FullscreenState::ExclusiveFullscreen
}

#[cfg(not(target_os = "windows"))]
fn is_exclusive_fullscreen() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn pointer_over_cards(overlay: &Overlay) -> bool {
    let hovered = crate::platform::windows::window_under_pointer();
    overlay
        .cards
        .iter()
        .filter_map(|card| card.window?.hwnd)
        .any(|hwnd| hwnd == hovered)
}

#[cfg(not(target_os = "windows"))]
fn pointer_over_cards(_overlay: &Overlay) -> bool {
    false
}

/// Record the height a card needs, as measured while painting it, and re-stack if it changed.
fn report_height(id: &str, height: f32, cx: &mut App) {
    let cards = &mut cx.global_mut::<Overlay>().cards;
    if let Some(card) = cards.iter_mut().find(|card| card.id == id)
        && (card.height - height).abs() > 0.5
    {
        card.height = height;
        cx.defer(relayout);
    }
}

/// Resolve and close a card after a user action.
///
/// Deferred because card listeners run while their own window is borrowed.
fn finish_card(id: &str, outcome: CardOutcome, cx: &mut App) {
    let id = id.to_string();
    cx.defer(move |cx| {
        // Switch windows before closing the card: only the foreground process may hand focus over.
        if outcome != CardOutcome::View || !focus_origin(&id, cx) {
            return_focus(&id, cx);
        }
        if let Some(reply) = take_card(&id, cx).and_then(|card| card.reply) {
            let _ = reply.send(outcome.into());
        }
    });
}

/// Bring the app that created a card to the foreground.
#[cfg(target_os = "windows")]
fn focus_origin(id: &str, cx: &App) -> bool {
    cx.global::<Overlay>()
        .card(id)
        .is_some_and(|card| crate::platform::windows::focus_origin_window(&card.origin))
}

#[cfg(not(target_os = "windows"))]
fn focus_origin(_id: &str, _cx: &App) -> bool {
    false
}

/// If the user was interacting with this card, give focus back to the app they came from.
#[cfg(target_os = "windows")]
fn return_focus(id: &str, cx: &App) {
    let card = cx.global::<Overlay>().card(id);
    if let Some(hwnd) = card.and_then(|card| card.window?.hwnd) {
        crate::platform::windows::return_focus_from(hwnd);
    }
}

#[cfg(not(target_os = "windows"))]
fn return_focus(_id: &str, _cx: &App) {}

/// Remove a card from the stack, close its window and pull the remaining cards together.
fn take_card(id: &str, cx: &mut App) -> Option<Card> {
    let overlay = cx.global_mut::<Overlay>();
    let index = overlay.cards.iter().position(|card| card.id == id)?;
    let card = overlay.cards.remove(index);
    if overlay.cards.is_empty() {
        overlay.anchor = None;
    }
    if let Some(window) = card.window {
        close_window(window, cx);
    }
    relayout(cx);
    Some(card)
}

/// Close every card, telling waiting agents to fall back to their native prompt.
fn close_all(cx: &mut App) {
    let ids: Vec<_> = cx
        .global::<Overlay>()
        .cards
        .iter()
        .map(|card| card.id.clone())
        .collect();
    for id in ids {
        return_focus(&id, cx);
    }
    cx.global_mut::<Overlay>().anchor = None;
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

/// Where a card goes in the stack, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    offset: f32,
    height: f32,
}

/// Assign a slot to every card that fits in `available` height, oldest first. The rest wait.
///
/// The first card always gets a slot, shrunk to fit if needed; its body scrolls.
fn stack_slots(heights: &[f32], available: f32) -> Vec<Slot> {
    let mut slots = Vec::new();
    let mut offset = 0.0;
    for &height in heights {
        let height = if slots.is_empty() {
            height.min(available)
        } else {
            height
        };
        if offset + height > available {
            break;
        }
        slots.push(Slot { offset, height });
        offset += height + CARD_GAP;
    }
    slots
}

/// Size, place and show all cards, starting at the configured corner of the chosen monitor.
#[cfg(target_os = "windows")]
fn relayout(cx: &mut App) {
    use crate::platform::windows::{
        compute_corner_position, hide_overlay_window, monitor_by_device, place_overlay_window,
        resolve_monitor, window_scale,
    };

    /// Windows moved to a monitor with another scale get resized by gpui; settle them again.
    const SETTLE_DELAY: Duration = Duration::from_millis(150);

    // Changing a window re-enters gpui through its window procedure, so do it from a task that is
    // not holding the app borrowed.
    cx.spawn(async move |cx| {
        let (corner, monitor, anchor, heights, windows) = cx.update(|cx| {
            let overlay = cx.global::<Overlay>();
            let heights: Vec<_> = overlay.cards.iter().map(|card| card.height).collect();
            let windows: Vec<_> = overlay
                .cards
                .iter()
                .map(|card| card.window.and_then(|window| window.hwnd))
                .collect();
            (
                overlay.corner,
                overlay.monitor.clone(),
                overlay.anchor.clone(),
                heights,
                windows,
            )
        });
        if windows.iter().flatten().next().is_none() {
            return;
        }
        let area = anchor
            .as_deref()
            .and_then(monitor_by_device)
            .unwrap_or_else(|| resolve_monitor(&monitor));
        let scale = area.scale;
        let physical = |logical: f32| (logical * scale).ceil() as i32;

        let work_area = area.work;
        let available = (work_area.bottom - work_area.top) as f32 / scale - 2.0 * SCREEN_MARGIN;
        let slots = stack_slots(&heights, available);
        let mut unsettled = false;
        for (index, hwnd) in windows.into_iter().enumerate() {
            let Some(hwnd) = hwnd else {
                continue;
            };
            let Some(slot) = slots.get(index) else {
                hide_overlay_window(hwnd);
                continue;
            };
            let (width, height) = (physical(CARD_WIDTH), physical(slot.height));
            let position = compute_corner_position(
                work_area,
                corner,
                width,
                height,
                physical(SCREEN_MARGIN),
                physical(slot.offset),
            );
            unsettled |= (window_scale(hwnd) - scale).abs() > f32::EPSILON;
            place_overlay_window(hwnd, position, (width, height));
            unsettled |= (window_scale(hwnd) - scale).abs() > f32::EPSILON;
        }

        cx.update(|cx| {
            let overlay = cx.global_mut::<Overlay>();
            if overlay.anchor.is_none() && !overlay.cards.is_empty() {
                overlay.anchor = Some(area.device.clone());
            }
            let cards = &mut overlay.cards;
            let waiting = cards.len().saturating_sub(slots.len());
            let mut views = Vec::new();
            for (index, card) in cards.iter_mut().enumerate() {
                card.visible = index < slots.len() && card.window.is_some();
                if let Some(window) = card.window {
                    let last_visible = index + 1 == slots.len();
                    views.push((window.handle, if last_visible { waiting } else { 0 }));
                }
            }
            for (view, waiting) in views {
                let _ = view.update(cx, |view, _, cx| view.set_waiting(waiting, cx));
            }
        });

        if unsettled {
            cx.background_executor().timer(SETTLE_DELAY).await;
            cx.update(relayout);
        }
    })
    .detach();
}

#[cfg(not(target_os = "windows"))]
fn relayout(_cx: &mut App) {}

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
        wait_limit_ms: None,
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

    let config = Config {
        position: corner,
        ..Config::default()
    };
    run_overlay(config, None, receiver);
    waiter
        .join()
        .map_err(|_| "demo reply thread panicked".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_stack_until_the_screen_is_full() {
        let slot = |offset, height| Slot { offset, height };
        assert_eq!(
            stack_slots(&[100.0, 200.0], 1000.0),
            [slot(0.0, 100.0), slot(100.0 + CARD_GAP, 200.0)]
        );
        // The third card would fit, but it must not jump ahead of the one already waiting.
        assert_eq!(
            stack_slots(&[100.0, 900.0, 50.0], 1000.0),
            [slot(0.0, 100.0)]
        );
    }

    #[test]
    fn an_oversized_card_shrinks_only_when_it_is_first() {
        let full_screen = Slot {
            offset: 0.0,
            height: 1000.0,
        };
        assert_eq!(stack_slots(&[5000.0, 100.0], 1000.0), [full_screen]);
        assert!(stack_slots(&[], 1000.0).is_empty());
    }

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
