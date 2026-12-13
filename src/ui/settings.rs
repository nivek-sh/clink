//! Settings window: the friendly way to change what `config.toml` holds, connect AI apps and see
//! what clink has been doing. Only people can use it; agents have no access to any of this.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, Div, Global, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, prelude::FluentBuilder, px, rgb, rgba, size,
};
use tokio::sync::oneshot;

use super::widgets::{
    ACCENT_TEXT, BACKGROUND, MUTED, SUBTLE, SUCCESS_TEXT, TEXT, WARNING_TEXT, button, choice, code,
    panel, row, toggle,
};
use super::{OverlayServices, UiCommand};
use crate::app::{PRODUCT_NAME, VERSION, repository_url};
use crate::config::{Config, Corner, MonitorChoice};
use crate::daemon::state::{PauseLength, UpdateProgress};
use crate::protocol::{AskOption, AskRequest, NotifyDoneRequest, OriginInfo};

const TITLE: &str = "clink MCP Settings";
/// How often the window refreshes what changes on its own (sessions, pauses, updates).
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// Completion notice durations offered as choices; any other value can be set in the file.
const NOTICE_SECONDS: [u64; 5] = [3, 6, 10, 20, 60];

/// Suggested lines for an agent's global instructions.
pub const AGENT_INSTRUCTIONS: &str = "\
When you need a decision or an answer from me, ask through clink's `ask` tool. If it returns
`deferred`, `disabled`, `skipped` or `expired`, ask me here instead. If it returns `pending`,
call `ask` again with its `question_id`. When you finish a long task, call `notify_done`.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Appearance,
    Notifications,
    Integrations,
    About,
}

impl Section {
    const ALL: [Section; 5] = [
        Section::General,
        Section::Appearance,
        Section::Notifications,
        Section::Integrations,
        Section::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Integrations => "Integrations",
            Self::About => "About",
        }
    }
}

/// The open settings window, if any.
struct SettingsWindow(Option<WindowHandle<SettingsView>>);

impl Global for SettingsWindow {}

/// Show the settings window, or bring it to the front if it is already open.
pub(super) fn open(welcome: bool, cx: &mut App) {
    let Some(services) = cx.try_global::<OverlayServices>().cloned() else {
        return;
    };
    if let Some(handle) = cx
        .try_global::<SettingsWindow>()
        .and_then(|window| window.0)
    {
        let shown = handle.update(cx, |view, window, cx| {
            if welcome {
                view.welcome = true;
                view.section = Section::General;
            }
            window.activate_window();
            bring_to_front(window);
            cx.notify();
        });
        if shown.is_ok() {
            return;
        }
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(760.0), px(600.0)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_resizable: true,
        window_min_size: Some(size(px(620.0), px(460.0))),
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| SettingsView::new(services, welcome, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = opening.await {
            cx.update(|cx| {
                cx.set_global(SettingsWindow(Some(handle)));
                let _ = handle.update(cx, |_, window, _| bring_to_front(window));
            });
        }
    })
    .detach();
}

#[cfg(target_os = "windows")]
fn bring_to_front(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = <Window as HasWindowHandle>::window_handle(window)
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        crate::platform::windows::bring_to_front(win32.hwnd.get());
    }
}

#[cfg(not(target_os = "windows"))]
fn bring_to_front(_window: &Window) {}

pub(super) struct SettingsView {
    services: OverlayServices,
    section: Section,
    /// Shown the first time clink runs.
    welcome: bool,
    /// Feedback for the last action, such as "Copied", and whether it is good news.
    message: Option<(SharedString, bool)>,
}

impl SettingsView {
    fn new(
        services: OverlayServices,
        welcome: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            services,
            section: Section::General,
            welcome,
            message: None,
        }
    }

    fn config(&self) -> Config {
        self.services.config.current_fresh()
    }

    fn change(&mut self, mutate: impl FnOnce(&mut Config), cx: &mut Context<Self>) {
        match self.services.config.update(mutate) {
            Ok(config) => {
                let _ = self.services.ui.send(UiCommand::ConfigChanged(config));
                self.message = None;
            }
            Err(err) => {
                self.message = Some((
                    format!(
                        "Not saved: fix {} first ({err}).",
                        self.services.config.path().display()
                    )
                    .into(),
                    false,
                ));
            }
        }
        cx.notify();
    }

    fn say(&mut self, text: impl Into<SharedString>, ok: bool, cx: &mut Context<Self>) {
        self.message = Some((text.into(), ok));
        cx.notify();
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.say(format!("Copied {what} to the clipboard."), true, cx);
    }

    fn show_test_question(&mut self, cx: &mut Context<Self>) {
        let option = |id: &str, label: &str| AskOption {
            id: id.to_string(),
            label: label.to_string(),
            description: None,
        };
        let (reply, _) = oneshot::channel();
        let _ = self.services.ui.send(UiCommand::ShowAsk {
            request: AskRequest {
                request_id: format!("test-{}", uuid::Uuid::new_v4()),
                question: "This is how a question from an agent looks. Pick an option (or press 1 or 2), type an answer, or close it.".into(),
                options: vec![
                    option("A", "Looks good"),
                    option("B", "Show me something else"),
                ],
                allow_free_text: true,
                context: Some("Nothing is sent anywhere: this is only a test.".into()),
                origin: test_origin(),
                wait_limit_ms: None,
            },
            reply,
        });
        self.say("Test question shown.", true, cx);
    }

    fn show_test_notice(&mut self, cx: &mut Context<Self>) {
        let seconds = self.config().done_timeout_secs;
        let _ = self.services.ui.send(UiCommand::ShowDone {
            request: NotifyDoneRequest {
                request_id: format!("test-{}", uuid::Uuid::new_v4()),
                summary: "This is how a completion notice looks. It closes by itself.".into(),
                origin: test_origin(),
            },
            timeout: Duration::from_secs(seconds),
        });
        self.say("Test notice shown.", true, cx);
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        if let Err(err) = crate::platform::windows::open_text_file(&path) {
            self.say(
                format!("Could not open {}: {err}", path.display()),
                false,
                cx,
            );
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (path, cx);
    }

    fn open_url(&mut self, url: String, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        if let Err(err) = crate::platform::windows::open_url(&url) {
            self.say(err.to_string(), false, cx);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (url, cx);
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(176.0))
            .h_full()
            .gap_1()
            .p_3()
            .bg(rgb(0x111318))
            .border_r_1()
            .border_color(rgba(0xFFFFFF14))
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .pb_3()
                    .child(div().text_base().text_color(rgb(TEXT)).child(PRODUCT_NAME))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(SUBTLE))
                            .child(SharedString::from(format!("Version {VERSION}"))),
                    ),
            )
            .children(Section::ALL.into_iter().map(|section| {
                let selected = section == self.section;
                div()
                    .id(SharedString::from(format!("section-{}", section.label())))
                    .cursor_pointer()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .text_sm()
                    .map(|item| {
                        if selected {
                            item.bg(rgba(0x3B82F633)).text_color(rgb(0xFFFFFF))
                        } else {
                            item.text_color(rgb(MUTED))
                                .hover(|style| style.bg(rgba(0xFFFFFF0F)))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        this.message = None;
                        cx.notify();
                    }))
                    .child(section.label())
            }))
    }

    fn render_banners(&self, cx: &mut Context<Self>) -> Div {
        let problems = self.services.config.problems();
        let mut banners = div().flex().flex_col().gap_2();
        if self.welcome && self.section == Section::General {
            banners = banners.child(
                banner(0x3B82F622, 0x5B9BFF66)
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child("clink MCP is running in the system tray."),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Connect it to your AI app so agents can ask you questions and tell you when they finish, without leaving your game or work.",
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .pt_1()
                            .child(
                                button("welcome-integrations", "Connect an AI app", true).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.section = Section::Integrations;
                                        this.welcome = false;
                                        cx.notify();
                                    }),
                                ),
                            )
                            .child(button("welcome-close", "Later", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.welcome = false;
                                    cx.notify();
                                },
                            ))),
                    ),
            );
        }
        if !problems.is_empty() {
            let path = self.services.config.path().to_path_buf();
            banners = banners.child(
                banner(0xFBBF241A, 0xFBBF2466)
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(WARNING_TEXT))
                            .child("Some settings in config.toml could not be read"),
                    )
                    .children(problems.into_iter().map(|problem| {
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(SharedString::from(format!("• {problem}")))
                    }))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        "Those settings keep their previous or default values until you fix the file.",
                    ))
                    .child(
                        div().flex().pt_1().child(
                            button("problems-open", "Open config.toml", false).on_click(
                                cx.listener(move |this, _, _, cx| this.open_path(path.clone(), cx)),
                            ),
                        ),
                    ),
            );
        }
        if let Some((message, ok)) = &self.message {
            banners = banners.child(
                div()
                    .text_xs()
                    .text_color(rgb(if *ok { SUCCESS_TEXT } else { WARNING_TEXT }))
                    .child(message.clone()),
            );
        }
        banners
    }

    fn render_general(&self, cx: &mut Context<Self>) -> Div {
        let config = self.config();
        #[cfg(target_os = "windows")]
        let autostart = crate::platform::autostart::is_enabled();
        #[cfg(not(target_os = "windows"))]
        let autostart = false;
        let paused = self.services.state.paused_until();

        let pause_controls = div()
            .flex()
            .gap_1p5()
            .children(PauseLength::CHOICES.into_iter().map(|length| {
                button(
                    SharedString::from(format!("pause-{}", length.label())),
                    length.label(),
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    #[cfg(target_os = "windows")]
                    crate::daemon::pause(&this.services.state, length);
                    #[cfg(not(target_os = "windows"))]
                    let _ = (this, length);
                    cx.notify();
                }))
            }))
            .when(paused.is_some(), |controls| {
                controls.child(button("resume", "Resume now", true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.services.state.resume();
                        cx.notify();
                    },
                )))
            });
        let pause_text = match &paused {
            Some(until) => format!(
                "Paused until {until}. Agents ask in their own app meanwhile; notices go to Recent."
            ),
            None => "Do not disturb for a while, e.g. during a match.".to_string(),
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                panel()
                    .child(row(
                        "Show cards",
                        Some("While off, agents ask you in their own app instead.".into()),
                        toggle("enabled", config.enabled).on_click(cx.listener(
                            |this, _, _, cx| this.change(|c| c.enabled = !c.enabled, cx),
                        )),
                    ))
                    .child(row(
                        "Start with Windows",
                        Some("Otherwise clink starts when an agent first needs it.".into()),
                        toggle("autostart", autostart).on_click(cx.listener(
                            move |this, _, _, cx| {
                                #[cfg(target_os = "windows")]
                                if let Err(err) =
                                    crate::platform::autostart::set_enabled(!autostart)
                                {
                                    this.say(
                                        format!("Could not change the startup setting: {err}"),
                                        false,
                                        cx,
                                    );
                                }
                                #[cfg(not(target_os = "windows"))]
                                let _ = this;
                                cx.notify();
                            },
                        )),
                    )),
            )
            .child(
                panel()
                    .child(row("Pause notifications", Some(pause_text.into()), div()))
                    .child(div().pb_2().child(pause_controls)),
            )
            .child(
                panel().child(row(
                    "Try it",
                    Some("See how cards look where you placed them.".into()),
                    div()
                        .flex()
                        .gap_1p5()
                        .child(
                            button("test-question", "Test question", false).on_click(
                                cx.listener(|this, _, _, cx| this.show_test_question(cx)),
                            ),
                        )
                        .child(
                            button("test-notice", "Test notice", false)
                                .on_click(cx.listener(|this, _, _, cx| this.show_test_notice(cx))),
                        ),
                )),
            )
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Div {
        let config = self.config();
        let corners = [
            (Corner::TopLeft, "Top left"),
            (Corner::TopRight, "Top right"),
            (Corner::BottomLeft, "Bottom left"),
            (Corner::BottomRight, "Bottom right"),
        ];
        let corner_grid =
            div()
                .grid()
                .grid_cols(2)
                .gap_1p5()
                .w(px(220.0))
                .children(corners.into_iter().map(|(corner, label)| {
                    choice(
                        SharedString::from(format!("corner-{}", corner.as_str())),
                        label,
                        config.position == corner,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.change(|c| c.position = corner, cx)),
                    )
                }));

        let mut monitor_choices: Vec<(MonitorChoice, String)> = vec![
            (MonitorChoice::Primary, "Main display".to_string()),
            (
                MonitorChoice::Cursor,
                "Where the mouse pointer is".to_string(),
            ),
            (
                MonitorChoice::ActiveWindow,
                "Where the window you are using is".to_string(),
            ),
        ];
        #[cfg(target_os = "windows")]
        {
            let monitors = crate::platform::windows::list_monitors();
            for monitor in &monitors {
                let main = if monitor.primary { " (main)" } else { "" };
                monitor_choices.push((
                    MonitorChoice::Display(monitor.device.clone()),
                    format!("{}{main}", monitor.label),
                ));
            }
            if let MonitorChoice::Display(device) = &config.monitor
                && !monitors.iter().any(|monitor| &monitor.device == device)
            {
                monitor_choices.push((
                    config.monitor.clone(),
                    format!("{device} (disconnected: using the main display)"),
                ));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(panel().child(row(
                "Corner",
                Some("Cards stack from this corner of the screen.".into()),
                corner_grid,
            )))
            .child(
                panel()
                    .child(row(
                        "Monitor",
                        Some(
                            "Chosen when the first card appears; the next ones join it there."
                                .into(),
                        ),
                        div(),
                    ))
                    .child(
                        div().flex().flex_col().gap_1p5().pb_2().children(
                            monitor_choices.into_iter().enumerate().map(
                                |(index, (monitor, label))| {
                                    let selected = config.monitor == monitor;
                                    choice(("monitor", index), label, selected).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            let monitor = monitor.clone();
                                            this.change(|c| c.monitor = monitor, cx);
                                        }),
                                    )
                                },
                            ),
                        ),
                    ),
            )
    }

    fn render_notifications(&self, cx: &mut Context<Self>) -> Div {
        let config = self.config();
        let history = self.services.state.history();
        let mut durations = NOTICE_SECONDS.to_vec();
        if !durations.contains(&config.done_timeout_secs) {
            durations.push(config.done_timeout_secs);
            durations.sort_unstable();
        }
        let duration_choices =
            div()
                .flex()
                .gap_1()
                .children(durations.into_iter().map(|seconds| {
                    choice(
                        ("notice-seconds", seconds as usize),
                        format!("{seconds} s"),
                        config.done_timeout_secs == seconds,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(|c| c.done_timeout_secs = seconds, cx)
                    }))
                }));

        let recent = div().flex().flex_col().gap_1().pb_2().map(|list| {
            if history.is_empty() {
                list.child(
                    div()
                        .text_xs()
                        .text_color(rgb(SUBTLE))
                        .child("Nothing yet."),
                )
            } else {
                list.children(history.into_iter().map(|notice| {
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(SUBTLE))
                                .child(SharedString::from(notice.time)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(160.0))
                                .truncate()
                                .text_color(rgb(ACCENT_TEXT))
                                .child(SharedString::from(notice.origin.display_label())),
                        )
                        .when(notice.missed, |line| {
                            line.child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(WARNING_TEXT))
                                    .child("missed"),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(TEXT))
                                .child(SharedString::from(notice.summary)),
                        )
                }))
            }
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                panel()
                    .child(row(
                        "Completion notices stay for",
                        Some("While visible. Hovering a card or playing in exclusive fullscreen stops the clock.".into()),
                        duration_choices,
                    ))
                    .child(row(
                        "Beep during exclusive fullscreen",
                        Some("Games in exclusive fullscreen hide every window, cards included. The card waits for you.".into()),
                        toggle("beep", config.exclusive_fullscreen_sound).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.change(
                                    |c| c.exclusive_fullscreen_sound = !c.exclusive_fullscreen_sound,
                                    cx,
                                )
                            },
                        )),
                    )),
            )
            .child(
                panel()
                    .child(row(
                        "Recent notices",
                        Some("Kept in memory until clink exits.".into()),
                        button("clear-history", "Clear", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.services.state.clear_history();
                                cx.notify();
                            },
                        )),
                    ))
                    .child(recent),
            )
    }

    fn copy_button(
        &self,
        id: &'static str,
        text: String,
        what: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        button(id, "Copy", false)
            .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), what, cx)))
    }

    fn render_integrations(&self, cx: &mut Context<Self>) -> Div {
        let exe = clink_exe();
        let claude = format!("claude mcp add --scope user clink -- \"{exe}\" mcp");
        let codex = format!("[mcp_servers.clink]\ncommand = '{exe}'\nargs = [\"mcp\"]");
        let sessions = self.services.state.sessions();

        let clients = panel()
            .child(client(
                "T3 Code",
                "Settings → MCP servers: add a server named clink with this command and the argument mcp.",
                exe.clone(),
                self.copy_button("copy-t3", exe.clone(), "the command", cx),
            ))
            .child(client(
                "Claude Code",
                "Run this once in a terminal.",
                claude.clone(),
                self.copy_button("copy-claude", claude, "the command", cx),
            ))
            .child(client(
                "Codex",
                "Add this to ~/.codex/config.toml. clink keeps questions open past Codex's 60-second tool limit by itself.",
                codex.clone(),
                self.copy_button("copy-codex", codex, "the configuration", cx),
            ))
            .child(client(
                "Your agent's instructions (optional)",
                "Add this to CLAUDE.md, AGENTS.md or similar so agents use clink consistently.",
                AGENT_INSTRUCTIONS.to_string(),
                self.copy_button(
                    "copy-instructions",
                    AGENT_INSTRUCTIONS.to_string(),
                    "the instructions",
                    cx,
                ),
            ));

        let connected = div().flex().flex_col().gap_1().pb_2().map(|list| {
            if sessions.is_empty() {
                list.child(div().text_xs().text_color(rgb(SUBTLE)).child(
                    "None yet. After adding clink to an app, start a new session there: open sessions do not load new MCP servers.",
                ))
            } else {
                list.children(sessions.into_iter().map(|session| {
                    let origin = &session.origin;
                    let client = origin
                        .client_name
                        .clone()
                        .unwrap_or_else(|| "unknown client".into());
                    let plural = |count: u32| if count == 1 { "" } else { "s" };
                    div()
                        .flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(TEXT))
                                .child(SharedString::from(format!(
                                    "{} · {client}",
                                    origin.display_label()
                                ))),
                        )
                        .child(div().flex_none().text_color(rgb(SUBTLE)).child(
                            SharedString::from(format!(
                                "{} · {} question{}, {} notice{}",
                                ago(session.last_seen.elapsed()),
                                session.questions,
                                plural(session.questions),
                                session.notices,
                                plural(session.notices),
                            )),
                        ))
                }))
            }
        });

        div().flex().flex_col().gap_3().child(clients).child(
            panel()
                .child(row(
                    "Connected agents",
                    Some("Sessions that talked to clink since it started.".into()),
                    div(),
                ))
                .child(connected),
        )
    }

    fn render_about(&self, cx: &mut Context<Self>) -> Div {
        let config = self.config();
        let update = self.services.state.update();
        let progress = self.services.state.update_progress();
        let status: SharedString = match (&progress, &update) {
            (UpdateProgress::Checking, _) => "Checking…".into(),
            (UpdateProgress::Downloading, Some(update)) => {
                format!("Downloading {}… clink restarts by itself.", update.tag).into()
            }
            (UpdateProgress::Failed(err), _) => err.clone().into(),
            (_, Some(update)) => format!("{} is available.", update.tag).into(),
            (UpdateProgress::UpToDate, None) => "You have the latest version.".into(),
            _ => format!("You have version {VERSION}.").into(),
        };
        let config_path = self.services.config.path().to_path_buf();
        let config_dir = config_path.parent().map(|dir| dir.to_path_buf());

        let update_buttons = div()
            .flex()
            .gap_1p5()
            .when_some(update.clone(), |buttons, update| {
                let notes = update.notes_url.clone();
                buttons
                    .child(button("notes", "What's new", false).on_click(
                        cx.listener(move |this, _, _, cx| this.open_url(notes.clone(), cx)),
                    ))
                    .child(
                        button("install-update", format!("Install {}", update.tag), true).on_click(
                            cx.listener(|this, _, _, cx| {
                                #[cfg(target_os = "windows")]
                                crate::daemon::update::install_in_background(
                                    this.services.state.clone(),
                                );
                                #[cfg(not(target_os = "windows"))]
                                let _ = this;
                                cx.notify();
                            }),
                        ),
                    )
            })
            .when(update.is_none(), |buttons| {
                buttons.child(button("check", "Check now", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        #[cfg(target_os = "windows")]
                        crate::daemon::update::check_in_background(this.services.state.clone());
                        #[cfg(not(target_os = "windows"))]
                        let _ = this;
                        cx.notify();
                    },
                )))
            });

        let file_buttons =
            div()
                .flex()
                .gap_1p5()
                .child(button("open-config", "Open", false).on_click(
                    cx.listener(move |this, _, _, cx| this.open_path(config_path.clone(), cx)),
                ))
                .when_some(config_dir, |buttons, dir| {
                    buttons.child(button("open-folder", "Folder", false).on_click(
                        cx.listener(move |this, _, _, cx| this.open_path(dir.clone(), cx)),
                    ))
                });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                panel()
                    .child(row("Updates", Some(status), update_buttons))
                    .child(row(
                        "Check for updates automatically",
                        Some("Once a day. Nothing is installed without your click.".into()),
                        toggle("auto-update", config.check_for_updates).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.change(|c| c.check_for_updates = !c.check_for_updates, cx)
                            },
                        )),
                    )),
            )
            .child(
                panel()
                    .child(row(
                        "Settings file",
                        Some(SharedString::from(
                            self.services.config.path().display().to_string(),
                        )),
                        file_buttons,
                    ))
                    .child(row(
                        "Source code and help",
                        Some("Open source under the MIT license.".into()),
                        button("repository", "GitHub", false).on_click(
                            cx.listener(|this, _, _, cx| this.open_url(repository_url(), cx)),
                        ),
                    )),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.section {
            Section::General => self.render_general(cx),
            Section::Appearance => self.render_appearance(cx),
            Section::Notifications => self.render_notifications(cx),
            Section::Integrations => self.render_integrations(cx),
            Section::About => self.render_about(cx),
        };
        div()
            .size_full()
            .flex()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .p_5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(div().text_xl().child(self.section.label()))
                            .child(self.render_banners(cx))
                            .child(content),
                    ),
            )
    }
}

/// One AI app's setup: name, steps, the text to copy and its copy button.
fn client(name: &'static str, steps: &'static str, snippet: String, copy: Stateful<Div>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .py_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().text_sm().text_color(rgb(TEXT)).child(name))
                .child(copy),
        )
        .child(div().text_xs().text_color(rgb(SUBTLE)).child(steps))
        .child(code(snippet))
}

fn banner(background: u32, border: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_xl()
        .bg(rgba(background))
        .border_1()
        .border_color(rgba(border))
}

fn test_origin() -> OriginInfo {
    OriginInfo {
        app_name: Some(PRODUCT_NAME.to_string()),
        source_label: Some("Test".to_string()),
        ..OriginInfo::default()
    }
}

/// `clink.exe` of this installation, as MCP clients should start it.
fn clink_exe() -> String {
    std::env::current_exe()
        .map(|exe| exe.with_file_name("clink.exe").display().to_string())
        .unwrap_or_else(|_| "clink.exe".to_string())
}

fn ago(elapsed: Duration) -> String {
    match elapsed.as_secs() {
        0..=59 => "just now".to_string(),
        seconds @ 60..=3599 => format!("{} min ago", seconds / 60),
        seconds => format!("{} h ago", seconds / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_times_read_naturally() {
        assert_eq!(ago(Duration::from_secs(5)), "just now");
        assert_eq!(ago(Duration::from_secs(150)), "2 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }
}
