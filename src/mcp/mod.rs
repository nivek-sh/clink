use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    handler::server::{
        router::tool::ToolRouter,
        wrapper::{Json, Parameters},
    },
    model::{Implementation, ProgressNotificationParam, ServerCapabilities, ServerConfig},
    service::{NotificationContext, RequestContext},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ipc::{auto_launch_enabled, default_pipe_name};
use crate::protocol::{
    AskOption, AskRequest, AskResponse, AskResumeRequest, DeferReason, IpcRequest, IpcResponse,
    NotifyDoneRequest, NotifyDoneResponse, OriginInfo,
};

/// How often a pending `ask` reports progress to clients that track it.
///
/// Clients such as Claude Code abort tool calls that stay silent for too long, and a question may
/// well wait until the user finishes a match.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

/// Environment variable with the longest time, in seconds, one `ask` call waits.
pub const MAX_WAIT_ENV: &str = "CLINK_MAX_WAIT_SECS";
/// Longest wait for clients that cancel tool calls after 60 seconds by default (Codex).
const SHORT_CLIENT_MAX_WAIT: Duration = Duration::from_secs(50);
/// MCP client names (lowercase substrings) that cancel tool calls after a minute by default.
const SHORT_TIMEOUT_CLIENTS: [&str; 1] = ["codex"];

/// How long to wait for a daemon to come back while it restarts (e.g. during an update).
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);
/// After this long without a daemon, start one ourselves instead of waiting for the installer.
const RELAUNCH_AFTER: Duration = Duration::from_secs(20);
const RECONNECT_DELAY: Duration = Duration::from_millis(250);

/// Most options one question may offer.
const MAX_OPTIONS: usize = 20;

const SERVER_INSTRUCTIONS: &str = "\
clink shows always-on-top interactive desktop cards when you need input from the user or want to announce task completion.

Rules for using clink:
1. Call `ask` when you need a user decision or free-text reply. The tool blocks until the user responds, clicks View, or closes the card.
2. If `ask` returns `status: \"deferred\"`, `status: \"disabled\"`, `status: \"skipped\"`, or `status: \"expired\"`, immediately fall back to your host application's native user-input tool (such as AskUserQuestion or your normal prompt) without retrying `ask` for that question.
3. If `ask` returns `status: \"pending\"`, the card is still open: call `ask` again with only its `question_id` to keep waiting, as many times as needed. Do not ask the question again.
4. If a pending `ask` is moved to the background, do not continue with work that depends on the answer, do not guess it, and do not ask again: wait for the result.
5. Call `notify_done` (non-blocking) when you finish a substantial task.
6. clink's settings are human-only and cannot be inspected or modified via MCP.";

/// Input parameters for the `ask` MCP tool.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct AskInput {
    /// The question or prompt to display on the floating card. Required, except when resuming
    /// with `question_id`.
    #[serde(default)]
    pub question: Option<String>,
    /// Optional list of clickable choices (up to 20, with unique ids). Clicking an option submits
    /// immediately; the user can also press 1-9.
    #[serde(default)]
    pub options: Vec<AskOption>,
    /// Whether to display a free-text input box. Defaults to true when `options` is empty, false otherwise.
    #[serde(default)]
    pub allow_free_text: Option<bool>,
    /// Optional brief context shown beneath the question (e.g., file path or command).
    #[serde(default)]
    pub context: Option<String>,
    /// Optional label identifying the project, workspace, or thread.
    #[serde(default)]
    pub source_label: Option<String>,
    /// Only to keep waiting for a question that returned `status: "pending"`: its `question_id`.
    /// Send no other fields with it.
    #[serde(default)]
    pub question_id: Option<String>,
}

/// Structured output returned by the `ask` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskToolOutput {
    /// Outcome status: "answered", "pending", "deferred", "disabled", "skipped", or "expired".
    pub status: String,
    /// Selected option id when the user clicked an option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<String>,
    /// Free-text answer submitted by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Additional reason when deferred ("view" | "dismissed") or skipped ("origin_focused" | "paused").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When pending: pass it back to `ask` as `question_id` to keep waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
}

impl AskToolOutput {
    fn status(status: &str) -> Self {
        Self {
            status: status.to_string(),
            selected_option: None,
            text: None,
            reason: None,
            question_id: None,
        }
    }
}

impl From<AskResponse> for AskToolOutput {
    fn from(resp: AskResponse) -> Self {
        match resp {
            AskResponse::Answered {
                selected_option,
                text,
            } => Self {
                selected_option,
                text,
                ..Self::status("answered")
            },
            AskResponse::Deferred { reason } => Self {
                reason: Some(
                    match reason {
                        DeferReason::View => "view",
                        DeferReason::Dismissed => "dismissed",
                    }
                    .to_string(),
                ),
                ..Self::status("deferred")
            },
            AskResponse::Disabled => Self::status("disabled"),
            AskResponse::Skipped { reason } => Self {
                reason: Some(reason.as_str().to_string()),
                ..Self::status("skipped")
            },
            AskResponse::Pending => Self::status("pending"),
            AskResponse::Expired => Self::status("expired"),
        }
    }
}

/// Input parameters for the `notify_done` MCP tool.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct NotifyDoneInput {
    /// Short summary describing what was completed.
    pub summary: String,
    /// Optional label identifying the project, workspace, or thread.
    #[serde(default)]
    pub source_label: Option<String>,
}

/// Structured output returned by the `notify_done` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotifyDoneToolOutput {
    /// Outcome status: "shown", "disabled", or "skipped".
    pub status: String,
    /// Additional reason when skipped ("origin_focused" | "paused").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<NotifyDoneResponse> for NotifyDoneToolOutput {
    fn from(resp: NotifyDoneResponse) -> Self {
        match resp {
            NotifyDoneResponse::Shown => Self {
                status: "shown".to_string(),
                reason: None,
            },
            NotifyDoneResponse::Disabled => Self {
                status: "disabled".to_string(),
                reason: None,
            },
            NotifyDoneResponse::Skipped { reason } => Self {
                status: "skipped".to_string(),
                reason: Some(reason.as_str().to_string()),
            },
        }
    }
}

/// Check the options an agent sent, so the card never shows ambiguous choices.
fn validate_options(options: &[AskOption]) -> Result<(), String> {
    if options.len() > MAX_OPTIONS {
        return Err(format!("at most {MAX_OPTIONS} options are allowed"));
    }
    let mut seen = std::collections::HashSet::new();
    for option in options {
        let id = option.id.trim();
        if id.is_empty() {
            return Err("every option needs a non-empty id".to_string());
        }
        if option.label.trim().is_empty() {
            return Err(format!("option '{id}' needs a non-empty label"));
        }
        if !seen.insert(id) {
            return Err(format!("option id '{id}' is used more than once"));
        }
    }
    Ok(())
}

/// MCP stdio server bridging an AI client session to the local clink desktop daemon.
#[derive(Clone)]
pub struct ClinkMcpServer {
    tool_router: ToolRouter<Self>,
    pipe_name: String,
    origin: OriginInfo,
    auto_launch: bool,
    keepalive_interval: Duration,
    /// Longest one `ask` call waits; `None` detects it from the client.
    max_wait: Option<Duration>,
    reconnect_timeout: Duration,
    /// Questions asked in this session that may still be open, to ask them again if the daemon
    /// restarted in the meantime.
    questions: Arc<Mutex<HashMap<String, AskRequest>>>,
}

impl ClinkMcpServer {
    pub fn new(pipe_name: String, origin: OriginInfo, auto_launch: bool) -> Self {
        Self {
            tool_router: Self::tool_router(),
            pipe_name,
            origin,
            auto_launch,
            keepalive_interval: KEEPALIVE_INTERVAL,
            max_wait: None,
            reconnect_timeout: RECONNECT_TIMEOUT,
            questions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Limit how long one `ask` call waits before answering `pending`.
    pub fn with_max_wait(mut self, max_wait: Option<Duration>) -> Self {
        self.max_wait = max_wait;
        self
    }

    fn origin_for(&self, client_name: Option<String>, source_label: Option<String>) -> OriginInfo {
        let mut origin = self.origin.clone();
        origin.client_name = client_name;
        if let Some(label) = source_label {
            let trimmed = label.trim();
            if !trimmed.is_empty() {
                origin.source_label = Some(trimmed.to_string());
            }
        }
        origin
    }

    /// How long one `ask` call may wait for a client called `client_name`.
    fn wait_limit(&self, client_name: Option<&str>) -> Option<Duration> {
        self.max_wait.or_else(|| {
            let name = client_name?.to_ascii_lowercase();
            SHORT_TIMEOUT_CLIENTS
                .iter()
                .any(|short| name.contains(short))
                .then_some(SHORT_CLIENT_MAX_WAIT)
        })
    }

    #[cfg(target_os = "windows")]
    async fn send_once(&self, req: &IpcRequest, auto_launch: bool) -> std::io::Result<IpcResponse> {
        crate::ipc::send_request(&self.pipe_name, req, auto_launch).await
    }

    #[cfg(not(target_os = "windows"))]
    async fn send_once(
        &self,
        _req: &IpcRequest,
        _auto_launch: bool,
    ) -> std::io::Result<IpcResponse> {
        Err(std::io::Error::other(
            "clink IPC is currently implemented for Windows only",
        ))
    }

    /// Send `req`, sending it again while the daemon restarts (an update, or a crash).
    async fn send_ipc(&self, req: &IpcRequest) -> Result<IpcResponse, ErrorData> {
        let failed = |err: std::io::Error| {
            ErrorData::internal_error(
                format!("failed to communicate with clink daemon: {err}"),
                None,
            )
        };
        let mut restarting_since = None;
        loop {
            let auto_launch = match restarting_since {
                None => self.auto_launch,
                Some(since) => {
                    self.auto_launch && tokio::time::Instant::elapsed(&since) >= RELAUNCH_AFTER
                }
            };
            match self.send_once(req, auto_launch).await {
                Ok(IpcResponse::Retry) => {}
                Ok(response) => return Ok(response),
                // The first attempt already launched a daemon if allowed: no daemon is an answer.
                Err(err) if restarting_since.is_none() && !is_connection_lost(&err) => {
                    return Err(failed(err));
                }
                Err(err) => {
                    if restarting_since.is_some_and(|since: tokio::time::Instant| {
                        since.elapsed() >= self.reconnect_timeout
                    }) {
                        return Err(failed(err));
                    }
                }
            }
            restarting_since.get_or_insert_with(tokio::time::Instant::now);
            if restarting_since.is_some_and(|since| since.elapsed() >= self.reconnect_timeout) {
                return Err(ErrorData::internal_error(
                    "the clink daemon did not come back after restarting",
                    None,
                ));
            }
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    }
}

/// Whether `err` means the daemon went away mid-request rather than never being there.
fn is_connection_lost(err: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        err.kind(),
        UnexpectedEof | BrokenPipe | ConnectionReset | ConnectionAborted
    ) || err.raw_os_error() == Some(109) // ERROR_BROKEN_PIPE
        || err.raw_os_error() == Some(232) // ERROR_NO_DATA
        || err.raw_os_error() == Some(233) // ERROR_PIPE_NOT_CONNECTED
}

/// Report progress periodically for as long as the returned future is polled.
async fn keep_alive(context: &RequestContext<RoleServer>, interval: Duration) {
    let Some(token) = context.meta.get_progress_token() else {
        return std::future::pending().await;
    };
    let mut progress = 0.0;
    loop {
        tokio::time::sleep(interval).await;
        progress += 1.0;
        let update = ProgressNotificationParam::new(token.clone(), progress)
            .with_message("Waiting for the user");
        // A closed connection also cancels the request, which ends this loop.
        let _ = context.peer.notify_progress(update).await;
    }
}

fn client_name(peer: &rmcp::Peer<RoleServer>) -> Option<String> {
    peer.peer_info()
        .map(|info| info.client_info.name.clone())
        .filter(|name| !name.trim().is_empty())
}

#[tool_router]
impl ClinkMcpServer {
    #[tool(
        name = "ask",
        description = "Ask the user a question via an always-on-top desktop card and wait for their reply. Supports clickable options, free-text input, or both. If the status is 'pending', call ask again with only question_id to keep waiting. If the status is 'deferred', 'disabled', 'skipped' or 'expired', fall back to the host app's native user-input prompt."
    )]
    async fn ask(
        &self,
        Parameters(input): Parameters<AskInput>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<AskToolOutput>, ErrorData> {
        let client = client_name(&context.peer);
        let wait_limit_ms = self
            .wait_limit(client.as_deref())
            .map(|limit| limit.as_millis() as u64);

        let request = match input.question_id.filter(|id| !id.trim().is_empty()) {
            Some(id) => {
                let id = id.trim().to_string();
                let known = self.questions.lock().unwrap().get(&id).cloned();
                match known {
                    // Ask again: a daemon that restarted meanwhile no longer knows it.
                    Some(mut request) => {
                        request.wait_limit_ms = wait_limit_ms;
                        IpcRequest::Ask(request)
                    }
                    None => IpcRequest::AskResume(AskResumeRequest {
                        request_id: id,
                        wait_limit_ms,
                    }),
                }
            }
            None => {
                let question = input.question.as_deref().unwrap_or_default().trim();
                if question.is_empty() {
                    return Err(ErrorData::invalid_params(
                        "question must not be empty",
                        None,
                    ));
                }
                validate_options(&input.options)
                    .map_err(|message| ErrorData::invalid_params(message, None))?;
                let options = input
                    .options
                    .into_iter()
                    .map(|option| AskOption {
                        id: option.id.trim().to_string(),
                        label: option.label.trim().to_string(),
                        description: option.description.filter(|d| !d.trim().is_empty()),
                    })
                    .collect::<Vec<_>>();
                let allow_free_text = input.allow_free_text.unwrap_or(options.is_empty());
                let request = AskRequest {
                    request_id: Uuid::new_v4().to_string(),
                    question: question.to_string(),
                    options,
                    allow_free_text,
                    context: input.context.filter(|c| !c.trim().is_empty()),
                    origin: self.origin_for(client, input.source_label),
                    wait_limit_ms,
                };
                self.questions
                    .lock()
                    .unwrap()
                    .insert(request.request_id.clone(), request.clone());
                IpcRequest::Ask(request)
            }
        };
        let id = match &request {
            IpcRequest::Ask(request) => request.request_id.clone(),
            IpcRequest::AskResume(request) => request.request_id.clone(),
            _ => unreachable!(),
        };

        // Dropping the IPC future on cancellation closes the pipe, which removes the card.
        let response = tokio::select! {
            response = self.send_ipc(&request) => response,
            () = context.ct.cancelled() => {
                self.questions.lock().unwrap().remove(&id);
                return Err(ErrorData::internal_error("ask was cancelled by the client", None));
            }
            () = keep_alive(&context, self.keepalive_interval) => unreachable!("keep_alive never completes"),
        };

        let answer = match response {
            Ok(IpcResponse::Ask(answer)) => answer,
            Ok(IpcResponse::Error { message }) => {
                self.questions.lock().unwrap().remove(&id);
                return Err(ErrorData::internal_error(message, None));
            }
            Ok(other) => {
                self.questions.lock().unwrap().remove(&id);
                return Err(ErrorData::internal_error(
                    format!("unexpected daemon response for ask: {other:?}"),
                    None,
                ));
            }
            Err(err) => {
                self.questions.lock().unwrap().remove(&id);
                return Err(err);
            }
        };
        let mut output = AskToolOutput::from(answer.clone());
        if answer == AskResponse::Pending {
            output.question_id = Some(id);
        } else {
            self.questions.lock().unwrap().remove(&id);
        }
        Ok(Json(output))
    }

    #[tool(
        name = "notify_done",
        description = "Show a brief, auto-dismissing always-on-top notification announcing that the agent finished its work. Non-blocking."
    )]
    async fn notify_done(
        &self,
        Parameters(input): Parameters<NotifyDoneInput>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<NotifyDoneToolOutput>, ErrorData> {
        let summary = input.summary.trim();
        if summary.is_empty() {
            return Err(ErrorData::invalid_params("summary must not be empty", None));
        }

        let request = IpcRequest::NotifyDone(NotifyDoneRequest {
            request_id: Uuid::new_v4().to_string(),
            summary: summary.to_string(),
            origin: self.origin_for(client_name(&context.peer), input.source_label),
        });

        match self.send_ipc(&request).await? {
            IpcResponse::NotifyDone(resp) => Ok(Json(resp.into())),
            IpcResponse::Error { message } => Err(ErrorData::internal_error(message, None)),
            other => Err(ErrorData::internal_error(
                format!("unexpected daemon response for notify_done: {other:?}"),
                None,
            )),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ClinkMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("clink", crate::app::VERSION))
            .with_instructions(SERVER_INSTRUCTIONS)
    }

    /// Tell a running daemon about this session, for its connection diagnostics. Never starts
    /// one: clients also start servers just to list their tools.
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let hello = IpcRequest::Hello {
            origin: self.origin_for(client_name(&context.peer), None),
        };
        let _ = self.send_once(&hello, false).await;
    }
}

/// Entry point for the stdio MCP server (`clink mcp`).
pub fn run(max_wait: Option<Duration>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let origin = crate::platform::windows::detect_origin();
    #[cfg(not(target_os = "windows"))]
    let origin = OriginInfo::default();

    let pipe_name = default_pipe_name();
    let auto_launch = auto_launch_enabled();
    let max_wait = max_wait.or_else(|| {
        std::env::var(MAX_WAIT_ENV)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|seconds| *seconds > 0)
            .map(Duration::from_secs)
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;

    rt.block_on(async move {
        let server = ClinkMcpServer::new(pipe_name, origin, auto_launch).with_max_wait(max_wait);
        let service = server
            .serve(stdio())
            .await
            .map_err(|err| format!("failed to start MCP stdio server: {err}"))?;
        service
            .waiting()
            .await
            .map_err(|err| format!("MCP stdio server exited with error: {err}"))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SkipReason;

    #[test]
    fn ask_tool_output_maps_all_variants() {
        let out: AskToolOutput = AskResponse::Answered {
            selected_option: Some("A".into()),
            text: None,
        }
        .into();
        assert_eq!(out.status, "answered");
        assert_eq!(out.selected_option.as_deref(), Some("A"));
        assert_eq!(out.text, None);
        assert_eq!(out.reason, None);

        let deferred: AskToolOutput = AskResponse::Deferred {
            reason: DeferReason::Dismissed,
        }
        .into();
        assert_eq!(deferred.status, "deferred");
        assert_eq!(deferred.reason.as_deref(), Some("dismissed"));

        let skipped: AskToolOutput = AskResponse::Skipped {
            reason: SkipReason::OriginFocused,
        }
        .into();
        assert_eq!(skipped.status, "skipped");
        assert_eq!(skipped.reason.as_deref(), Some("origin_focused"));

        let disabled: AskToolOutput = AskResponse::Disabled.into();
        assert_eq!(disabled.status, "disabled");
    }

    #[test]
    fn notify_done_tool_output_maps_all_variants() {
        assert_eq!(
            NotifyDoneToolOutput::from(NotifyDoneResponse::Shown).status,
            "shown"
        );
        assert_eq!(
            NotifyDoneToolOutput::from(NotifyDoneResponse::Disabled).status,
            "disabled"
        );
        let skipped = NotifyDoneToolOutput::from(NotifyDoneResponse::Skipped {
            reason: SkipReason::OriginFocused,
        });
        assert_eq!(skipped.status, "skipped");
        assert_eq!(skipped.reason.as_deref(), Some("origin_focused"));
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn a_pending_ask_keeps_reporting_progress() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use rmcp::ClientHandler;
        use rmcp::model::CallToolRequestParams;
        use rmcp::service::{NotificationContext, RoleClient};

        #[derive(Clone, Default)]
        struct ProgressCounter(Arc<AtomicUsize>);

        impl ClientHandler for ProgressCounter {
            async fn on_progress(
                &self,
                _params: ProgressNotificationParam,
                _context: NotificationContext<RoleClient>,
            ) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let pipe = format!(r"\\.\pipe\clink-keepalive-{}", Uuid::new_v4());
        let _daemon = crate::ipc::spawn_pipe_server(pipe.clone(), |_, _| async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            IpcResponse::Ask(AskResponse::Disabled)
        })
        .unwrap();
        let mut server = ClinkMcpServer::new(pipe, OriginInfo::default(), false);
        server.keepalive_interval = Duration::from_millis(50);

        let (client_io, server_io) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move { server.serve(server_io).await.unwrap() });
        let counter = ProgressCounter::default();
        let client = counter.clone().serve(client_io).await.unwrap();
        let _server = server.await.unwrap();

        let arguments = serde_json::json!({ "question": "Still there?" });
        client
            .call_tool(
                CallToolRequestParams::new("ask")
                    .with_arguments(arguments.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert!(counter.0.load(Ordering::SeqCst) >= 3);
    }
}
