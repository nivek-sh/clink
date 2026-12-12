//! Resident desktop daemon: owns the human-only config, the tray icon and the overlay cards, and
//! answers `clink mcp` sessions over the Named Pipe.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::config::{Config, ConfigStore, default_config_path};
use crate::ipc::{CancelSignal, default_pipe_name};
use crate::protocol::{
    AskRequest, AskResponse, IpcRequest, IpcResponse, NotifyDoneRequest, NotifyDoneResponse,
    OriginInfo, SkipReason,
};
use crate::ui::UiCommand;

/// Decides what happens to each IPC request, independently of how cards are rendered.
struct DaemonService {
    config: ConfigStore,
    ui: mpsc::UnboundedSender<UiCommand>,
    desktop: Desktop,
}

/// Desktop queries and effects the service depends on, replaceable in tests.
struct Desktop {
    is_origin_focused: fn(&OriginInfo) -> bool,
    is_exclusive_fullscreen: fn() -> bool,
    play_sound: Box<dyn Fn() + Send + Sync>,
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
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::Ask(request) => IpcResponse::Ask(self.ask(request, cancel).await),
            IpcRequest::NotifyDone(request) => IpcResponse::NotifyDone(self.notify_done(request)),
        }
    }

    async fn ask(&self, request: AskRequest, mut cancel: CancelSignal) -> AskResponse {
        let config = self.config.current_fresh();
        if !config.enabled {
            return AskResponse::Disabled;
        }
        if (self.desktop.is_origin_focused)(&request.origin) {
            return AskResponse::Skipped {
                reason: SkipReason::OriginFocused,
            };
        }

        let request_id = request.request_id.clone();
        let (reply, answer) = oneshot::channel();
        if self.ui.send(UiCommand::ShowAsk { request, reply }).is_err() {
            return AskResponse::Disabled;
        }

        self.alert_if_fullscreen(&config);

        tokio::select! {
            // A dropped reply means the overlay is shutting down.
            answer = answer => answer.unwrap_or(AskResponse::Disabled),
            () = cancel.cancelled() => {
                let _ = self.ui.send(UiCommand::Remove { request_id });
                AskResponse::Disabled
            }
        }
    }

    fn notify_done(&self, request: NotifyDoneRequest) -> NotifyDoneResponse {
        let config = self.config.current_fresh();
        if !config.enabled {
            return NotifyDoneResponse::Disabled;
        }
        if (self.desktop.is_origin_focused)(&request.origin) {
            return NotifyDoneResponse::Skipped {
                reason: SkipReason::OriginFocused,
            };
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
/// immediately when another instance is already running.
#[cfg(target_os = "windows")]
pub fn run() -> Result<(), String> {
    use crate::ipc::spawn_pipe_server;
    use crate::platform::FullscreenState;
    use crate::platform::tray::{self, TrayEvent};
    use crate::platform::windows::{
        SingleInstance, is_origin_focused, launch_ui_access_copy, play_fallback_sound,
        query_fullscreen_state,
    };

    if launch_ui_access_copy() {
        return Ok(());
    }

    let pipe_name = default_pipe_name();
    let _instance = match SingleInstance::acquire(&instance_name(&pipe_name)) {
        Ok(Some(instance)) => instance,
        Ok(None) => {
            eprintln!("clink is already running");
            return Ok(());
        }
        Err(err) => return Err(format!("failed to create the single-instance lock: {err}")),
    };

    let config = ConfigStore::open(default_config_path());
    let (ui, commands) = mpsc::unbounded_channel();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;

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
        },
    });
    let server = {
        let _guard = runtime.enter();
        spawn_pipe_server(pipe_name.clone(), move |request, cancel| {
            Arc::clone(&service).handle(request, cancel)
        })
        .map_err(|err| format!("failed to listen on '{pipe_name}': {err}"))?
    };

    let corner = config.current().position;
    let tray = tray::spawn(config, move |event| {
        let _ = ui.send(match event {
            TrayEvent::ConfigChanged(config) => UiCommand::ConfigChanged(config),
            TrayEvent::Quit => UiCommand::Quit,
        });
    })
    .map_err(|err| format!("failed to create the tray icon: {err}"))?;

    crate::ui::run_overlay(corner, commands);

    drop(tray);
    runtime.block_on(server.shutdown());
    runtime.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn run() -> Result<(), String> {
    Err("the clink daemon is currently implemented for Windows only".to_string())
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
        });
        let pipe = format!(r"\\.\pipe\clink-daemon-test-{id}");
        let server = spawn_pipe_server(pipe.clone(), move |request, cancel| {
            Arc::clone(&service).handle(request, cancel)
        })
        .unwrap();
        Harness {
            pipe,
            commands,
            config_dir,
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

    #[test]
    fn instance_name_is_a_valid_mutex_name() {
        assert_eq!(
            instance_name(r"\\.\pipe\clink-someone"),
            r"Local\clink-someone-daemon"
        );
    }
}
