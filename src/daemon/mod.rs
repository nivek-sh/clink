//! Resident desktop daemon: owns the human-only config, the tray icon and the overlay cards, and
//! answers `clink mcp` sessions over the Named Pipe.

pub mod state;
#[cfg(target_os = "windows")]
pub mod update;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot, watch};

use self::state::{Activity, DaemonState, Notice};
use crate::config::{Config, ConfigStore, default_config_path};
use crate::ipc::{CancelSignal, default_pipe_name};
use crate::protocol::{
    AskRequest, AskResponse, AskResumeRequest, IpcRequest, IpcResponse, NotifyDoneRequest,
    NotifyDoneResponse, OriginInfo, SkipReason,
};
use crate::ui::UiCommand;

/// How long a question whose agent stopped waiting (see [`AskRequest::wait_limit_ms`]) stays on
/// screen without the agent coming back for it.
const PARKED_QUESTION_TTL: Duration = Duration::from_secs(5 * 60);
/// How often parked questions are checked.
const PARKED_SWEEP_INTERVAL: Duration = Duration::from_secs(15);

/// Decides what happens to each IPC request, independently of how cards are rendered.
struct DaemonService {
    config: ConfigStore,
    ui: mpsc::UnboundedSender<UiCommand>,
    desktop: Desktop,
    state: Arc<DaemonState>,
    questions: Mutex<HashMap<String, Question>>,
}

/// An open question card.
struct Question {
    /// Set once the card closes.
    result: watch::Receiver<Option<AskResponse>>,
    /// Since when no caller is waiting for the answer, if none is.
    parked_since: Option<Instant>,
}

/// Desktop queries and effects the service depends on, replaceable in tests.
struct Desktop {
    is_origin_focused: fn(&OriginInfo) -> bool,
    is_exclusive_fullscreen: fn() -> bool,
    play_sound: Box<dyn Fn() + Send + Sync>,
    /// Local time as `HH:MM`.
    clock: fn() -> String,
}

impl DaemonService {
    /// Nothing can be drawn over an exclusive-fullscreen game, so let the user know by sound that
    /// a card is waiting.
    fn alert_if_fullscreen(&self, config: &Config) {
        if config.exclusive_fullscreen_sound && (self.desktop.is_exclusive_fullscreen)() {
            (self.desktop.play_sound)();
        }
    }

    async fn handle(self: Arc<Self>, request: IpcRequest, cancel: CancelSignal) -> IpcResponse {
        match request {
            IpcRequest::Ping => IpcResponse::Pong {
                version: crate::app::VERSION.to_string(),
            },
            IpcRequest::Hello { origin } => {
                self.state.record_session(&origin, Activity::Connected);
                IpcResponse::Ok
            }
            IpcRequest::Ask(request) => self.ask(request, cancel).await,
            IpcRequest::AskResume(request) => self.resume(request, cancel).await,
            IpcRequest::NotifyDone(request) => IpcResponse::NotifyDone(self.notify_done(request)),
            IpcRequest::OpenSettings => {
                let _ = self.ui.send(UiCommand::OpenSettings { welcome: false });
                IpcResponse::Ok
            }
            IpcRequest::Shutdown { restart } => {
                if restart {
                    self.state.set_restarting();
                }
                let _ = self.ui.send(UiCommand::Quit);
                IpcResponse::Ok
            }
        }
    }

    fn skip_reason(&self, origin: &OriginInfo) -> Option<SkipReason> {
        if self.state.is_paused() {
            Some(SkipReason::Paused)
        } else if (self.desktop.is_origin_focused)(origin) {
            Some(SkipReason::OriginFocused)
        } else {
            None
        }
    }

    async fn ask(self: Arc<Self>, request: AskRequest, cancel: CancelSignal) -> IpcResponse {
        let id = request.request_id.clone();
        let wait_limit = request.wait_limit_ms.map(Duration::from_millis);
        // The same question sent again, e.g. after the connection broke: keep waiting for it.
        if self.questions.lock().unwrap().contains_key(&id) {
            return self.wait(&id, wait_limit, cancel).await;
        }

        let config = self.config.current_fresh();
        if !config.enabled {
            return IpcResponse::Ask(AskResponse::Disabled);
        }
        if let Some(reason) = self.skip_reason(&request.origin) {
            return IpcResponse::Ask(AskResponse::Skipped { reason });
        }
        self.state.record_session(&request.origin, Activity::Asked);

        let (reply, answer) = oneshot::channel();
        if self.ui.send(UiCommand::ShowAsk { request, reply }).is_err() {
            return IpcResponse::Ask(AskResponse::Disabled);
        }
        let (result, receiver) = watch::channel(None);
        self.questions.lock().unwrap().insert(
            id.clone(),
            Question {
                result: receiver,
                parked_since: None,
            },
        );
        self.count_pending();
        let service = Arc::clone(&self);
        tokio::spawn(async move {
            // A dropped reply means the overlay is shutting down.
            let answer = answer.await.unwrap_or(AskResponse::Disabled);
            let _ = result.send(Some(answer));
            service.count_pending();
        });

        self.alert_if_fullscreen(&config);
        self.wait(&id, wait_limit, cancel).await
    }

    async fn resume(
        self: Arc<Self>,
        request: AskResumeRequest,
        cancel: CancelSignal,
    ) -> IpcResponse {
        let wait_limit = request.wait_limit_ms.map(Duration::from_millis);
        self.wait(&request.request_id, wait_limit, cancel).await
    }

    /// Wait for the answer to question `id`, at most `wait_limit`.
    async fn wait(
        &self,
        id: &str,
        wait_limit: Option<Duration>,
        mut cancel: CancelSignal,
    ) -> IpcResponse {
        let mut result = {
            let mut questions = self.questions.lock().unwrap();
            let Some(question) = questions.get_mut(id) else {
                return IpcResponse::Ask(AskResponse::Expired);
            };
            question.parked_since = None;
            question.result.clone()
        };
        let limit = async {
            match wait_limit {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };

        tokio::select! {
            answer = result.wait_for(Option::is_some) => {
                let answer = answer.ok().and_then(|answer| answer.clone()).unwrap_or(AskResponse::Disabled);
                self.forget(id);
                if answer == AskResponse::Disabled && self.state.is_restarting() {
                    IpcResponse::Retry
                } else {
                    IpcResponse::Ask(answer)
                }
            }
            () = cancel.cancelled() => {
                self.forget(id);
                let _ = self.ui.send(UiCommand::Remove { request_id: id.to_string() });
                IpcResponse::Ask(AskResponse::Disabled)
            }
            () = limit => {
                if let Some(question) = self.questions.lock().unwrap().get_mut(id) {
                    question.parked_since = Some(Instant::now());
                }
                IpcResponse::Ask(AskResponse::Pending)
            }
        }
    }

    fn forget(&self, id: &str) {
        self.questions.lock().unwrap().remove(id);
        self.count_pending();
    }

    /// Publish how many cards wait for an answer.
    fn count_pending(&self) {
        let pending = self
            .questions
            .lock()
            .unwrap()
            .values()
            .filter(|question| question.result.borrow().is_none())
            .count();
        self.state.set_pending_questions(pending);
    }

    /// Close questions whose agent stopped coming back for them.
    fn sweep_parked(&self, ttl: Duration) {
        let expired: Vec<String> = {
            let mut questions = self.questions.lock().unwrap();
            let expired: Vec<String> = questions
                .iter()
                .filter(|(_, question)| {
                    question
                        .parked_since
                        .is_some_and(|since| since.elapsed() >= ttl)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &expired {
                questions.remove(id);
            }
            expired
        };
        if expired.is_empty() {
            return;
        }
        for request_id in expired {
            let _ = self.ui.send(UiCommand::Remove { request_id });
        }
        self.count_pending();
    }

    fn notify_done(&self, request: NotifyDoneRequest) -> NotifyDoneResponse {
        let config = self.config.current_fresh();
        if !config.enabled {
            return NotifyDoneResponse::Disabled;
        }
        let skip = self.skip_reason(&request.origin);
        if skip == Some(SkipReason::OriginFocused) {
            return NotifyDoneResponse::Skipped {
                reason: SkipReason::OriginFocused,
            };
        }
        self.state
            .record_session(&request.origin, Activity::Notified);
        self.state.record_notice(Notice {
            time: (self.desktop.clock)(),
            summary: request.summary.clone(),
            origin: request.origin.clone(),
            missed: skip.is_some(),
        });
        if let Some(reason) = skip {
            return NotifyDoneResponse::Skipped { reason };
        }

        let timeout = Duration::from_secs(config.done_timeout_secs);
        match self.ui.send(UiCommand::ShowDone { request, timeout }) {
            Ok(()) => {
                self.alert_if_fullscreen(&config);
                NotifyDoneResponse::Shown
            }
            Err(_) => NotifyDoneResponse::Disabled,
        }
    }
}

/// Entry point for the resident desktop daemon (`clink`). Returns when the user quits clink, or
/// right away when another instance is already running (asking it to show its settings unless
/// `background`).
#[cfg(target_os = "windows")]
pub fn run(background: bool) -> Result<(), String> {
    use crate::ipc::spawn_pipe_server;
    use crate::platform::FullscreenState;
    use crate::platform::tray::{self, TrayEvent};
    use crate::platform::windows::{
        is_origin_focused, launch_ui_access_copy, local_time_label, play_fallback_sound,
        query_fullscreen_state,
    };

    if launch_ui_access_copy(background) {
        return Ok(());
    }

    let pipe_name = default_pipe_name();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;

    let Some(_instance) = runtime.block_on(acquire_instance(&pipe_name, background))? else {
        return Ok(());
    };

    crate::config::migrate_legacy_config();
    let config = ConfigStore::open(default_config_path());
    let state = Arc::new(DaemonState::default());
    let (ui, commands) = mpsc::unbounded_channel();

    // Listen before the UI is up: requests queue in the channel, so an auto-launching client
    // connects without waiting for graphics initialization.
    let service = Arc::new(DaemonService {
        config: config.clone(),
        ui: ui.clone(),
        desktop: Desktop {
            is_origin_focused,
            is_exclusive_fullscreen: || {
                query_fullscreen_state() == FullscreenState::ExclusiveFullscreen
            },
            play_sound: Box::new(play_fallback_sound),
            clock: local_time_label,
        },
        state: Arc::clone(&state),
        questions: Mutex::new(HashMap::new()),
    });
    let server = {
        let _guard = runtime.enter();
        let sweeper = Arc::clone(&service);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(PARKED_SWEEP_INTERVAL);
            loop {
                interval.tick().await;
                sweeper.sweep_parked(PARKED_QUESTION_TTL);
            }
        });
        spawn_pipe_server(pipe_name.clone(), move |request, cancel| {
            Arc::clone(&service).handle(request, cancel)
        })
        .map_err(|err| format!("failed to listen on '{pipe_name}': {err}"))?
    };

    let tray = {
        let ui = ui.clone();
        tray::spawn(config.clone(), Arc::clone(&state), move |event| {
            let _ = ui.send(match event {
                TrayEvent::ConfigChanged(config) => UiCommand::ConfigChanged(config),
                TrayEvent::OpenSettings => UiCommand::OpenSettings { welcome: false },
                TrayEvent::Quit => UiCommand::Quit,
            });
        })
        .map_err(|err| format!("failed to create the tray icon: {err}"))?
    };
    {
        let _guard = runtime.enter();
        update::spawn_checker(config.clone(), Arc::clone(&state));
    }

    if config.was_created() && !background {
        let _ = ui.send(UiCommand::OpenSettings { welcome: true });
    }
    crate::ui::run_overlay(
        config.current(),
        Some(crate::ui::OverlayServices { config, state, ui }),
        commands,
    );

    drop(tray);
    runtime.block_on(server.shutdown());
    runtime.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

/// Become the only daemon for `pipe_name`. Returns `None` when another one is running; unless
/// `background`, that one is asked to show its settings.
///
/// A daemon that is exiting (e.g. during an update) still holds the lock for a moment after its
/// pipe closes, so this waits for it instead of giving up.
#[cfg(target_os = "windows")]
async fn acquire_instance(
    pipe_name: &str,
    background: bool,
) -> Result<Option<crate::platform::windows::SingleInstance>, String> {
    use crate::ipc::send_request;
    use crate::platform::windows::SingleInstance;

    const ATTEMPTS: usize = 50;
    for _ in 0..ATTEMPTS {
        match SingleInstance::acquire(&instance_name(pipe_name)) {
            Ok(Some(instance)) => return Ok(Some(instance)),
            Ok(None) => {}
            Err(err) => return Err(format!("failed to create the single-instance lock: {err}")),
        }
        let request = if background {
            IpcRequest::Ping
        } else {
            // Windows only lets the process the user just started take the foreground.
            if let Some(daemon) = crate::platform::windows::pipe_server_process(pipe_name) {
                crate::platform::windows::allow_foreground(daemon.id());
            }
            IpcRequest::OpenSettings
        };
        if send_request(pipe_name, &request, false).await.is_ok() {
            eprintln!("clink is already running");
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    eprintln!("clink is already running but does not answer");
    Ok(None)
}

#[cfg(not(target_os = "windows"))]
pub fn run(_background: bool) -> Result<(), String> {
    Err("the clink daemon is currently implemented for Windows only".to_string())
}

/// Ask the running daemon to exit and wait until it has (`clink quit`).
#[cfg(target_os = "windows")]
pub fn quit(restart: bool) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;
    runtime.block_on(async {
        let pipe = default_pipe_name();
        let Some(process) = crate::platform::windows::pipe_server_process(&pipe) else {
            println!("clink is not running");
            return Ok(());
        };
        match crate::ipc::send_request(&pipe, &IpcRequest::Shutdown { restart }, false).await {
            Ok(IpcResponse::Ok) => {}
            Ok(other) => return Err(format!("the running clink did not accept quit: {other:?}")),
            Err(err) => return Err(format!("could not reach the running clink: {err}")),
        }
        if process.wait(Duration::from_secs(15)) {
            Ok(())
        } else {
            Err("the running clink did not exit in time".to_string())
        }
    })
}

#[cfg(not(target_os = "windows"))]
pub fn quit(_restart: bool) -> Result<(), String> {
    Err("the clink daemon is currently implemented for Windows only".to_string())
}

/// Pause notifications for `length`, from now.
#[cfg(target_os = "windows")]
pub fn pause(state: &DaemonState, length: state::PauseLength) {
    let now = crate::platform::windows::seconds_since_local_midnight();
    let (seconds, until) = length.resolve(now);
    state.pause(Duration::from_secs(u64::from(seconds)), until);
}

/// Mutex name scoped to the logon session and to the pipe, so isolated pipes can coexist.
#[cfg(target_os = "windows")]
fn instance_name(pipe_name: &str) -> String {
    let pipe = pipe_name.rsplit('\\').next().unwrap_or(pipe_name);
    format!(r"Local\{pipe}-daemon")
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::ipc::{PipeServerHandle, send_request, spawn_pipe_server};
    use crate::protocol::DeferReason;

    struct Harness {
        pipe: String,
        commands: mpsc::UnboundedReceiver<UiCommand>,
        config_dir: std::path::PathBuf,
        service: Arc<DaemonService>,
        _server: PipeServerHandle,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.config_dir);
        }
    }

    fn start(config: Config, is_origin_focused: fn(&OriginInfo) -> bool) -> Harness {
        start_on(
            config,
            Desktop {
                is_origin_focused,
                is_exclusive_fullscreen: || false,
                play_sound: Box::new(|| panic!("unexpected sound")),
                clock: || "12:34".to_string(),
            },
        )
    }

    fn start_on(config: Config, desktop: Desktop) -> Harness {
        let id = uuid::Uuid::new_v4();
        let config_dir = std::env::temp_dir().join(format!("clink-daemon-test-{id}"));
        let path = config_dir.join("config.toml");
        config.save(&path).unwrap();

        let (ui, commands) = mpsc::unbounded_channel();
        let service = Arc::new(DaemonService {
            config: ConfigStore::open(path),
            ui,
            desktop,
            state: Arc::new(DaemonState::default()),
            questions: Mutex::new(HashMap::new()),
        });
        let pipe = format!(r"\\.\pipe\clink-daemon-test-{id}");
        let handler = Arc::clone(&service);
        let server = spawn_pipe_server(pipe.clone(), move |request, cancel| {
            Arc::clone(&handler).handle(request, cancel)
        })
        .unwrap();
        Harness {
            pipe,
            commands,
            config_dir,
            service,
            _server: server,
        }
    }

    fn ask(id: &str) -> IpcRequest {
        IpcRequest::Ask(AskRequest {
            request_id: id.into(),
            question: "Continue?".into(),
            options: vec![],
            allow_free_text: true,
            context: None,
            origin: OriginInfo::default(),
            wait_limit_ms: None,
        })
    }

    fn ask_within(id: &str, limit_ms: u64) -> IpcRequest {
        let IpcRequest::Ask(mut request) = ask(id) else {
            unreachable!()
        };
        request.wait_limit_ms = Some(limit_ms);
        IpcRequest::Ask(request)
    }

    fn resume(id: &str) -> IpcRequest {
        IpcRequest::AskResume(AskResumeRequest {
            request_id: id.into(),
            wait_limit_ms: Some(5_000),
        })
    }

    fn done() -> IpcRequest {
        IpcRequest::NotifyDone(NotifyDoneRequest {
            request_id: "done".into(),
            summary: "Finished".into(),
            origin: OriginInfo::default(),
        })
    }

    #[tokio::test]
    async fn disabled_config_answers_without_touching_the_ui() {
        let config = Config {
            enabled: false,
            ..Config::default()
        };
        let mut harness = start(config, |_| false);

        assert_eq!(
            send_request(&harness.pipe, &ask("1"), false).await.unwrap(),
            IpcResponse::Ask(AskResponse::Disabled)
        );
        assert_eq!(
            send_request(&harness.pipe, &done(), false).await.unwrap(),
            IpcResponse::NotifyDone(NotifyDoneResponse::Disabled)
        );
        assert!(harness.commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn focused_origin_skips_cards() {
        let mut harness = start(Config::default(), |_| true);
        let reason = SkipReason::OriginFocused;

        assert_eq!(
            send_request(&harness.pipe, &ask("1"), false).await.unwrap(),
            IpcResponse::Ask(AskResponse::Skipped { reason })
        );
        assert_eq!(
            send_request(&harness.pipe, &done(), false).await.unwrap(),
            IpcResponse::NotifyDone(NotifyDoneResponse::Skipped { reason })
        );
        assert!(harness.commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn ask_waits_for_the_card_and_notify_done_does_not() {
        let mut harness = start(Config::default(), |_| false);
        let pipe = harness.pipe.clone();
        let pending = tokio::spawn(async move { send_request(&pipe, &ask("1"), false).await });

        let Some(UiCommand::ShowAsk { request, reply }) = harness.commands.recv().await else {
            panic!("expected a ShowAsk command");
        };
        assert_eq!(request.request_id, "1");
        assert!(!pending.is_finished());

        assert_eq!(
            send_request(&harness.pipe, &done(), false).await.unwrap(),
            IpcResponse::NotifyDone(NotifyDoneResponse::Shown)
        );
        let Some(UiCommand::ShowDone { timeout, .. }) = harness.commands.recv().await else {
            panic!("expected a ShowDone command");
        };
        assert_eq!(timeout, Duration::from_secs(6));

        let answer = AskResponse::Deferred {
            reason: DeferReason::View,
        };
        reply.send(answer.clone()).unwrap();
        assert_eq!(pending.await.unwrap().unwrap(), IpcResponse::Ask(answer));
    }

    #[tokio::test]
    async fn exclusive_fullscreen_plays_a_sound_unless_muted() {
        for sound_enabled in [true, false] {
            let config = Config {
                exclusive_fullscreen_sound: sound_enabled,
                ..Config::default()
            };
            let sounds = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&sounds);
            let mut harness = start_on(
                config,
                Desktop {
                    is_origin_focused: |_| false,
                    is_exclusive_fullscreen: || true,
                    play_sound: Box::new(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }),
                    clock: || "12:34".to_string(),
                },
            );

            assert_eq!(
                send_request(&harness.pipe, &done(), false).await.unwrap(),
                IpcResponse::NotifyDone(NotifyDoneResponse::Shown)
            );
            // The card is still queued so it is there when the user leaves the game.
            assert!(matches!(
                harness.commands.try_recv(),
                Ok(UiCommand::ShowDone { .. })
            ));
            assert_eq!(sounds.load(Ordering::SeqCst), usize::from(sound_enabled));
        }
    }

    #[tokio::test]
    async fn client_disconnect_removes_its_card() {
        let mut harness = start(Config::default(), |_| false);
        let pipe = harness.pipe.clone();
        let pending = tokio::spawn(async move { send_request(&pipe, &ask("gone"), false).await });

        let Some(UiCommand::ShowAsk { reply, .. }) = harness.commands.recv().await else {
            panic!("expected a ShowAsk command");
        };
        pending.abort();

        let command = tokio::time::timeout(Duration::from_secs(2), harness.commands.recv())
            .await
            .expect("daemon did not notice the disconnect");
        assert!(matches!(
            command,
            Some(UiCommand::Remove { request_id }) if request_id == "gone"
        ));
        drop(reply);
    }

    #[tokio::test]
    async fn a_question_outlives_a_short_wait_and_can_be_resumed() {
        let mut harness = start(Config::default(), |_| false);
        let first = send_request(&harness.pipe, &ask_within("slow", 50), false)
            .await
            .unwrap();
        assert_eq!(first, IpcResponse::Ask(AskResponse::Pending));
        let Some(UiCommand::ShowAsk { reply, .. }) = harness.commands.recv().await else {
            panic!("expected a ShowAsk command");
        };
        // Parked, not removed: the card stays while nobody waits.
        assert!(harness.commands.try_recv().is_err());
        assert_eq!(harness.service.state.pending_questions(), 1);

        // Answered while parked: the next resume returns at once.
        reply
            .send(AskResponse::Answered {
                selected_option: Some("A".into()),
                text: None,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(harness.service.state.pending_questions(), 0);
        assert_eq!(
            send_request(&harness.pipe, &resume("slow"), false)
                .await
                .unwrap(),
            IpcResponse::Ask(AskResponse::Answered {
                selected_option: Some("A".into()),
                text: None
            })
        );
        assert_eq!(
            send_request(&harness.pipe, &resume("slow"), false)
                .await
                .unwrap(),
            IpcResponse::Ask(AskResponse::Expired)
        );
    }

    #[tokio::test]
    async fn parked_questions_close_when_their_agent_never_returns() {
        let mut harness = start(Config::default(), |_| false);
        send_request(&harness.pipe, &ask_within("lost", 10), false)
            .await
            .unwrap();
        let Some(UiCommand::ShowAsk { .. }) = harness.commands.recv().await else {
            panic!("expected a ShowAsk command");
        };
        harness.service.sweep_parked(Duration::from_secs(60));
        assert!(harness.commands.try_recv().is_err(), "too early");
        harness.service.sweep_parked(Duration::ZERO);
        assert!(matches!(
            harness.commands.try_recv(),
            Ok(UiCommand::Remove { request_id }) if request_id == "lost"
        ));
        assert_eq!(
            send_request(&harness.pipe, &resume("lost"), false)
                .await
                .unwrap(),
            IpcResponse::Ask(AskResponse::Expired)
        );
    }

    #[tokio::test]
    async fn a_restart_asks_waiting_agents_to_send_their_question_again() {
        let mut harness = start(Config::default(), |_| false);
        let pipe = harness.pipe.clone();
        let pending = tokio::spawn(async move { send_request(&pipe, &ask("kept"), false).await });
        let Some(UiCommand::ShowAsk { reply, .. }) = harness.commands.recv().await else {
            panic!("expected a ShowAsk command");
        };

        assert_eq!(
            send_request(
                &harness.pipe,
                &IpcRequest::Shutdown { restart: true },
                false
            )
            .await
            .unwrap(),
            IpcResponse::Ok
        );
        assert!(matches!(
            harness.commands.recv().await,
            Some(UiCommand::Quit)
        ));
        // The overlay answers every open card with `Disabled` while quitting.
        reply.send(AskResponse::Disabled).unwrap();
        assert_eq!(pending.await.unwrap().unwrap(), IpcResponse::Retry);
    }

    #[tokio::test]
    async fn paused_notifications_skip_cards_but_keep_notices_in_history() {
        let mut harness = start(Config::default(), |_| false);
        harness
            .service
            .state
            .pause(Duration::from_secs(60), "13:00".into());
        let reason = SkipReason::Paused;
        assert_eq!(
            send_request(&harness.pipe, &ask("1"), false).await.unwrap(),
            IpcResponse::Ask(AskResponse::Skipped { reason })
        );
        assert_eq!(
            send_request(&harness.pipe, &done(), false).await.unwrap(),
            IpcResponse::NotifyDone(NotifyDoneResponse::Skipped { reason })
        );
        assert!(harness.commands.try_recv().is_err());
        let history = harness.service.state.history();
        assert_eq!(history.len(), 1);
        assert!(history[0].missed);
        assert_eq!(history[0].time, "12:34");
    }

    #[test]
    fn instance_name_is_a_valid_mutex_name() {
        assert_eq!(
            instance_name(r"\\.\pipe\clink-someone"),
            r"Local\clink-someone-daemon"
        );
    }
}
