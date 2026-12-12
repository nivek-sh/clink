use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use crate::protocol::{IpcRequest, IpcResponse};

/// Environment variable allowing tests or advanced setups to override the Named Pipe path.
pub const PIPE_NAME_ENV: &str = "CLINK_PIPE_NAME";
/// Environment variable disabling automatic daemon launch from `clink mcp` (useful in tests).
pub const NO_AUTOSTART_ENV: &str = "CLINK_NO_AUTOSTART";

/// Compute the default user-scoped Windows Named Pipe path (or read `CLINK_PIPE_NAME`).
pub fn default_pipe_name() -> String {
    if let Ok(custom) = std::env::var(PIPE_NAME_ENV) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    let sanitized: String = user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    format!(r"\\.\pipe\clink-{sanitized}")
}

/// Returns true if auto-launching the desktop daemon is permitted.
pub fn auto_launch_enabled() -> bool {
    match std::env::var(NO_AUTOSTART_ENV) {
        Ok(val) => {
            let v = val.trim().to_ascii_lowercase();
            !(v == "1" || v == "true" || v == "yes")
        }
        Err(_) => true,
    }
}

/// Write a single JSON line followed by `\n` and flush.
pub async fn write_json_line<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let mut bytes = serde_json::to_vec(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

/// Read a single newline-delimited JSON frame. Returns `Ok(None)` on clean EOF.
pub async fn read_json_line<R, T>(reader: &mut BufReader<R>) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    let parsed = serde_json::from_str(line.trim_end_matches(['\r', '\n']))
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(parsed))
}

/// Token signaled when an IPC client disconnects before receiving a response
/// (for example when an MCP tool call is cancelled or the host process exits).
#[derive(Clone, Debug)]
pub struct CancelSignal {
    rx: watch::Receiver<bool>,
}

impl CancelSignal {
    /// Returns true if the client has already disconnected.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Resolves as soon as the client disconnects.
    pub async fn cancelled(&mut self) {
        if *self.rx.borrow() {
            return;
        }
        let _ = self.rx.changed().await;
    }
}

#[cfg(target_os = "windows")]
mod windows_pipe {
    use std::os::windows::process::CommandExt;

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, ServerOptions};
    use tokio::task::JoinHandle;
    use tokio::time::sleep;

    use super::*;

    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const MAX_CONNECT_ATTEMPTS: usize = 40;
    const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(50);

    /// Send one IPC request over the Windows Named Pipe and await the daemon's response.
    ///
    /// If `auto_launch` is true and the pipe does not exist yet, this spawns the daemon
    /// (`clink.exe` with no arguments) and retries until it is ready.
    ///
    /// Dropping the returned future before completion closes the underlying pipe handle,
    /// which immediately triggers the daemon's [`CancelSignal`] so any pending card is removed.
    pub async fn send_request(
        pipe_name: &str,
        request: &IpcRequest,
        auto_launch: bool,
    ) -> io::Result<IpcResponse> {
        let mut client = connect_with_retry(pipe_name, auto_launch).await?;
        write_json_line(&mut client, request).await?;

        let mut reader = BufReader::new(client);
        read_json_line(&mut reader)
            .await?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "daemon closed pipe"))
    }

    async fn connect_with_retry(pipe_name: &str, auto_launch: bool) -> io::Result<NamedPipeClient> {
        let mut launched_daemon = false;

        for attempt in 0..MAX_CONNECT_ATTEMPTS {
            match ClientOptions::new().open(pipe_name) {
                Ok(client) => return Ok(client),
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    sleep(CONNECT_RETRY_DELAY).await;
                }
                Err(err) if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                    if auto_launch && !launched_daemon {
                        spawn_daemon_detached()?;
                        launched_daemon = true;
                        sleep(CONNECT_RETRY_DELAY).await;
                    } else if launched_daemon && attempt + 1 < MAX_CONNECT_ATTEMPTS {
                        sleep(CONNECT_RETRY_DELAY).await;
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }

        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("timed out connecting to clink daemon pipe '{pipe_name}'"),
        ))
    }

    fn spawn_daemon_detached() -> io::Result<()> {
        let exe = std::env::current_exe()?;
        std::process::Command::new(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }

    /// Handle to a running Windows Named Pipe server. Dropping it stops accepting new clients.
    pub struct PipeServerHandle {
        shutdown_tx: watch::Sender<bool>,
        join_handle: Option<JoinHandle<()>>,
    }

    impl PipeServerHandle {
        /// Gracefully stop the pipe accept loop.
        pub async fn shutdown(mut self) {
            let _ = self.shutdown_tx.send(true);
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.await;
            }
        }
    }

    impl Drop for PipeServerHandle {
        fn drop(&mut self) {
            let _ = self.shutdown_tx.send(true);
            if let Some(handle) = self.join_handle.take() {
                handle.abort();
            }
        }
    }

    /// Start a multi-client Windows Named Pipe server on `pipe_name`.
    ///
    /// Each incoming request invokes `handler(request, cancel_signal)` concurrently.
    /// If the client disconnects while `handler` is awaiting user input, `cancel_signal`
    /// fires immediately so the daemon can clean up orphaned cards.
    pub fn spawn_pipe_server<F, Fut>(
        pipe_name: String,
        handler: F,
    ) -> io::Result<PipeServerHandle>
    where
        F: Fn(IpcRequest, CancelSignal) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = IpcResponse> + Send + 'static,
    {
        // Create the first pipe instance synchronously so callers know the pipe is live
        // as soon as `spawn_pipe_server` returns.
        let initial_server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)?;

        let handler = Arc::new(handler);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let join_handle = tokio::spawn(async move {
            let mut server = initial_server;

            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    connect_res = server.connect() => {
                        if let Err(err) = connect_res {
                            eprintln!("clink pipe connect error: {err}");
                            continue;
                        }

                        let connected = server;
                        // Create the next listening instance immediately so concurrent MCP clients
                        // never hit a gap while this client is served.
                        match ServerOptions::new().create(&pipe_name) {
                            Ok(next) => server = next,
                            Err(err) => {
                                eprintln!("clink pipe re-create error: {err}");
                                break;
                            }
                        }

                        let handler = Arc::clone(&handler);
                        tokio::spawn(async move {
                            handle_client(connected, handler).await;
                        });
                    }
                }
            }
        });

        Ok(PipeServerHandle {
            shutdown_tx,
            join_handle: Some(join_handle),
        })
    }

    async fn handle_client<F, Fut>(
        pipe: tokio::net::windows::named_pipe::NamedPipeServer,
        handler: Arc<F>,
    ) where
        F: Fn(IpcRequest, CancelSignal) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = IpcResponse> + Send + 'static,
    {
        let (read_half, mut write_half) = tokio::io::split(pipe);
        let mut reader = BufReader::new(read_half);

        let request = match read_json_line::<_, IpcRequest>(&mut reader).await {
            Ok(Some(req)) => req,
            Ok(None) => return,
            Err(err) => {
                let _ = write_json_line(
                    &mut write_half,
                    &IpcResponse::Error {
                        message: format!("invalid IPC request: {err}"),
                    },
                )
                .await;
                return;
            }
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_signal = CancelSignal { rx: cancel_rx };

        // Monitor the client's read half for EOF/disconnect while the handler waits.
        let disconnect_watcher = tokio::spawn(async move {
            let mut probe = [0u8; 1];
            loop {
                match reader.read(&mut probe).await {
                    Ok(0) | Err(_) => {
                        let _ = cancel_tx.send(true);
                        break;
                    }
                    Ok(_) => continue,
                }
            }
        });

        let response = handler(request, cancel_signal).await;
        disconnect_watcher.abort();
        let _ = write_json_line(&mut write_half, &response).await;
    }
}

#[cfg(target_os = "windows")]
pub use windows_pipe::{PipeServerHandle, send_request, spawn_pipe_server};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_pipe_name_starts_with_windows_pipe_prefix() {
        let name = default_pipe_name();
        if std::env::var(PIPE_NAME_ENV).is_err() {
            assert!(name.starts_with(r"\\.\pipe\clink-"), "got: {name}");
        }
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn pipe_server_handles_concurrent_requests_and_disconnect_cancellation() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        let pipe_name = format!(r"\\.\pipe\clink-test-{}", uuid::Uuid::new_v4());
        let cancelled_flag = Arc::new(AtomicBool::new(false));
        let cancelled_notify = Arc::new(Notify::new());
        let handler_started = Arc::new(Notify::new());

        let flag_clone = Arc::clone(&cancelled_flag);
        let notify_clone = Arc::clone(&cancelled_notify);
        let started_clone = Arc::clone(&handler_started);

        let server = spawn_pipe_server(pipe_name.clone(), move |req, mut cancel| {
            let flag = Arc::clone(&flag_clone);
            let notify = Arc::clone(&notify_clone);
            let started = Arc::clone(&started_clone);
            async move {
                match req {
                    IpcRequest::Ping => IpcResponse::Pong {
                        version: "0.1.0".into(),
                    },
                    IpcRequest::Ask(ask) if ask.question == "wait-forever" => {
                        started.notify_one();
                        cancel.cancelled().await;
                        flag.store(true, Ordering::SeqCst);
                        notify.notify_one();
                        IpcResponse::Ask(crate::protocol::AskResponse::Disabled)
                    }
                    IpcRequest::Ask(ask) => IpcResponse::Ask(crate::protocol::AskResponse::Answered {
                        selected_option: None,
                        text: Some(format!("echo: {}", ask.question)),
                    }),
                    IpcRequest::NotifyDone(_) => {
                        IpcResponse::NotifyDone(crate::protocol::NotifyDoneResponse::Shown)
                    }
                }
            }
        })
        .expect("failed to start test pipe server");

        // 1. Verify Ping works.
        let pong = send_request(&pipe_name, &IpcRequest::Ping, false)
            .await
            .expect("ping failed");
        assert_eq!(
            pong,
            IpcResponse::Pong {
                version: "0.1.0".into()
            }
        );

        // 2. Verify concurrent Ask requests do not block each other.
        let p1 = pipe_name.clone();
        let p2 = pipe_name.clone();
        let req1 = IpcRequest::Ask(crate::protocol::AskRequest {
            request_id: "1".into(),
            question: "first".into(),
            options: vec![],
            allow_free_text: true,
            context: None,
            origin: Default::default(),
        });
        let req2 = IpcRequest::Ask(crate::protocol::AskRequest {
            request_id: "2".into(),
            question: "second".into(),
            options: vec![],
            allow_free_text: true,
            context: None,
            origin: Default::default(),
        });
        let (r1, r2) = tokio::join!(
            send_request(&p1, &req1, false),
            send_request(&p2, &req2, false),
        );
        assert_eq!(
            r1.unwrap(),
            IpcResponse::Ask(crate::protocol::AskResponse::Answered {
                selected_option: None,
                text: Some("echo: first".into()),
            })
        );
        assert_eq!(
            r2.unwrap(),
            IpcResponse::Ask(crate::protocol::AskResponse::Answered {
                selected_option: None,
                text: Some("echo: second".into()),
            })
        );

        // 3. Verify client disconnect triggers CancelSignal on the daemon side.
        let p3 = pipe_name.clone();
        let pending_client = tokio::spawn(async move {
            let _ = send_request(
                &p3,
                &IpcRequest::Ask(crate::protocol::AskRequest {
                    request_id: "3".into(),
                    question: "wait-forever".into(),
                    options: vec![],
                    allow_free_text: true,
                    context: None,
                    origin: Default::default(),
                }),
                false,
            )
            .await;
        });

        handler_started.notified().await;
        pending_client.abort();
        let _ = pending_client.await;

        tokio::time::timeout(Duration::from_secs(2), cancelled_notify.notified())
            .await
            .expect("daemon did not observe client disconnect");
        assert!(cancelled_flag.load(Ordering::SeqCst));

        server.shutdown().await;
    }
}
