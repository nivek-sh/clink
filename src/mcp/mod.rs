use std::time::Duration;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    handler::server::{
        router::tool::ToolRouter,
        wrapper::{Json, Parameters},
    },
    model::{Implementation, ProgressNotificationParam, ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::stdio,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ipc::{auto_launch_enabled, default_pipe_name};
use crate::protocol::{
    AskOption, AskRequest, AskResponse, DeferReason, IpcRequest, IpcResponse, NotifyDoneRequest,
    NotifyDoneResponse, OriginInfo, SkipReason,
};

/// How often a pending `ask` reports progress to clients that track it.
///
/// Clients such as Claude Code abort tool calls that stay silent for too long, and a question may
/// well wait until the user finishes a match.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

const SERVER_INSTRUCTIONS: &str = "\
clink shows always-on-top interactive desktop cards when you need input from the user or want to announce task completion.

Rules for using clink:
1. Call `ask` when you need a user decision or free-text reply. The tool blocks until the user responds, clicks View, or closes the card.
2. If `ask` returns `status: \"deferred\"`, `status: \"disabled\"`, or `status: \"skipped\"`, immediately fall back to your host application's native user-input tool (such as AskUserQuestion or your normal prompt) without retrying `ask` for that question.
3. If a pending `ask` is moved to the background, do not continue with work that depends on the answer, do not guess it, and do not ask again: wait for the result.
4. Call `notify_done` (non-blocking) when you finish a substantial task.
5. clink's settings are human-only and cannot be inspected or modified via MCP.";

/// Input parameters for the `ask` MCP tool.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct AskInput {
    /// The question or prompt to display on the floating card.
    pub question: String,
    /// Optional list of clickable choices. Clicking an option submits immediately.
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
}

/// Structured output returned by the `ask` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskToolOutput {
    /// Outcome status: "answered", "deferred", "disabled", or "skipped".
    pub status: String,
    /// Selected option id when the user clicked an option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_option: Option<String>,
    /// Free-text answer submitted by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Additional reason when deferred ("view" | "dismissed") or skipped ("origin_focused").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<AskResponse> for AskToolOutput {
    fn from(resp: AskResponse) -> Self {
        match resp {
            AskResponse::Answered {
                selected_option,
                text,
            } => Self {
                status: "answered".to_string(),
                selected_option,
                text,
                reason: None,
            },
            AskResponse::Deferred { reason } => Self {
                status: "deferred".to_string(),
                selected_option: None,
                text: None,
                reason: Some(match reason {
                    DeferReason::View => "view".to_string(),
                    DeferReason::Dismissed => "dismissed".to_string(),
                }),
            },
            AskResponse::Disabled => Self {
                status: "disabled".to_string(),
                selected_option: None,
                text: None,
                reason: None,
            },
            AskResponse::Skipped { reason } => Self {
                status: "skipped".to_string(),
                selected_option: None,
                text: None,
                reason: Some(match reason {
                    SkipReason::OriginFocused => "origin_focused".to_string(),
                }),
            },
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
    /// Additional reason when skipped ("origin_focused").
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
                reason: Some(match reason {
                    SkipReason::OriginFocused => "origin_focused".to_string(),
                }),
            },
        }
    }
}

/// MCP stdio server bridging an AI client session to the local clink desktop daemon.
#[derive(Clone)]
pub struct ClinkMcpServer {
    tool_router: ToolRouter<Self>,
    pipe_name: String,
    origin: OriginInfo,
    auto_launch: bool,
    keepalive_interval: Duration,
}

impl ClinkMcpServer {
    pub fn new(pipe_name: String, origin: OriginInfo, auto_launch: bool) -> Self {
        Self {
            tool_router: Self::tool_router(),
            pipe_name,
            origin,
            auto_launch,
            keepalive_interval: KEEPALIVE_INTERVAL,
        }
    }

    fn origin_with_override(&self, source_label: Option<String>) -> OriginInfo {
        let mut origin = self.origin.clone();
        if let Some(label) = source_label {
            let trimmed = label.trim();
            if !trimmed.is_empty() {
                origin.source_label = Some(trimmed.to_string());
            }
        }
        origin
    }

    #[cfg(target_os = "windows")]
    async fn send_ipc(&self, req: IpcRequest) -> Result<IpcResponse, ErrorData> {
        crate::ipc::send_request(&self.pipe_name, &req, self.auto_launch)
            .await
            .map_err(|err| {
                ErrorData::internal_error(
                    format!("failed to communicate with clink daemon: {err}"),
                    None,
                )
            })
    }

    #[cfg(not(target_os = "windows"))]
    async fn send_ipc(&self, _req: IpcRequest) -> Result<IpcResponse, ErrorData> {
        Err(ErrorData::internal_error(
            "clink IPC is currently implemented for Windows only",
            None,
        ))
    }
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

#[tool_router]
impl ClinkMcpServer {
    #[tool(
        name = "ask",
        description = "Ask the user a question via an always-on-top desktop card and wait for their reply. Supports clickable options, free-text input, or both. If the response status is 'deferred', 'disabled', or 'skipped', fall back to the host app's native user-input prompt."
    )]
    async fn ask(
        &self,
        Parameters(input): Parameters<AskInput>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<AskToolOutput>, ErrorData> {
        let question = input.question.trim();
        if question.is_empty() {
            return Err(ErrorData::invalid_params(
                "question must not be empty",
                None,
            ));
        }

        let allow_free_text = input.allow_free_text.unwrap_or(input.options.is_empty());

        let request = IpcRequest::Ask(AskRequest {
            request_id: Uuid::new_v4().to_string(),
            question: question.to_string(),
            options: input.options,
            allow_free_text,
            context: input.context.filter(|c| !c.trim().is_empty()),
            origin: self.origin_with_override(input.source_label),
        });

        // Dropping the IPC future on cancellation closes the pipe, which removes the card.
        let response = tokio::select! {
            response = self.send_ipc(request) => response?,
            () = context.ct.cancelled() => {
                return Err(ErrorData::internal_error("ask was cancelled by the client", None));
            }
            () = keep_alive(&context, self.keepalive_interval) => unreachable!("keep_alive never completes"),
        };

        match response {
            IpcResponse::Ask(resp) => Ok(Json(resp.into())),
            IpcResponse::Error { message } => Err(ErrorData::internal_error(message, None)),
            other => Err(ErrorData::internal_error(
                format!("unexpected daemon response for ask: {other:?}"),
                None,
            )),
        }
    }

    #[tool(
        name = "notify_done",
        description = "Show a brief, auto-dismissing always-on-top notification announcing that the agent finished its work. Non-blocking."
    )]
    async fn notify_done(
        &self,
        Parameters(input): Parameters<NotifyDoneInput>,
    ) -> Result<Json<NotifyDoneToolOutput>, ErrorData> {
        let summary = input.summary.trim();
        if summary.is_empty() {
            return Err(ErrorData::invalid_params("summary must not be empty", None));
        }

        let request = IpcRequest::NotifyDone(NotifyDoneRequest {
            request_id: Uuid::new_v4().to_string(),
            summary: summary.to_string(),
            origin: self.origin_with_override(input.source_label),
        });

        match self.send_ipc(request).await? {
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
            .with_server_info(Implementation::new("clink", env!("CARGO_PKG_VERSION")))
            .with_instructions(SERVER_INSTRUCTIONS)
    }
}

/// Entry point for the stdio MCP server (`clink mcp`).
pub fn run() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let origin = crate::platform::windows::detect_origin();
    #[cfg(not(target_os = "windows"))]
    let origin = OriginInfo::default();

    let pipe_name = default_pipe_name();
    let auto_launch = auto_launch_enabled();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to initialize async runtime: {err}"))?;

    rt.block_on(async move {
        let server = ClinkMcpServer::new(pipe_name, origin, auto_launch);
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
