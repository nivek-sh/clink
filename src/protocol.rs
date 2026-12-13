use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Metadata identifying the host application that spawned `clink mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OriginInfo {
    /// Process ID of the originating GUI application, if detected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Native window handle (HWND on Windows) encoded as an integer, if resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwnd: Option<isize>,
    /// Display name of the originating app or session (e.g., "T3 Code", "Windows Terminal").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// Working directory or project label for the calling agent session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    /// Name the MCP client gave itself during the handshake (e.g., "claude-code").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
}

impl OriginInfo {
    /// Short label naming where a request came from, for cards and menus.
    pub fn display_label(&self) -> String {
        match (&self.app_name, &self.source_label) {
            (Some(app), Some(source)) => format!("{app} · {source}"),
            (Some(name), None) | (None, Some(name)) => name.clone(),
            (None, None) => "AI agent".to_string(),
        }
    }
}

/// A selectable option presented on an `ask` card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AskOption {
    /// Stable identifier returned in `selected_option` when clicked (e.g. "A", "yes").
    pub id: String,
    /// Short human-readable label displayed on the option button.
    pub label: String,
    /// Optional brief description shown under or beside the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Payload sent from `clink mcp` to the daemon when an agent invokes `ask`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskRequest {
    pub request_id: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default)]
    pub allow_free_text: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default)]
    pub origin: OriginInfo,
    /// How long the caller can wait for an answer. When it runs out the daemon answers
    /// [`AskResponse::Pending`] and keeps the card open for [`IpcRequest::AskResume`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_limit_ms: Option<u64>,
}

impl AskRequest {
    /// Returns true if the card should render a free-text input field.
    pub fn shows_text_input(&self) -> bool {
        self.allow_free_text || self.options.is_empty()
    }
}

/// Reason why a user deferred an `ask` card back to the originating app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeferReason {
    /// User clicked the "View" button to focus the originating app.
    View,
    /// User clicked the "Close (x)" button to dismiss without switching windows.
    Dismissed,
}

/// Reason why clink skipped showing a card without waiting for user action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The originating app is already the active foreground window.
    OriginFocused,
    /// The user paused notifications for a while.
    Paused,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OriginFocused => "origin_focused",
            Self::Paused => "paused",
        }
    }
}

/// Result returned from the daemon to `clink mcp` for an `ask` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AskResponse {
    Answered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_option: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Deferred {
        reason: DeferReason,
    },
    Disabled,
    Skipped {
        reason: SkipReason,
    },
    /// Not answered yet: the caller's wait limit ran out, and the card is still open.
    Pending,
    /// The question is no longer open, so it cannot be resumed.
    Expired,
}

/// Payload sent from `clink mcp` to the daemon when an agent invokes `notify_done`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyDoneRequest {
    pub request_id: String,
    pub summary: String,
    #[serde(default)]
    pub origin: OriginInfo,
}

/// Result returned for a `notify_done` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NotifyDoneResponse {
    Shown,
    Disabled,
    Skipped { reason: SkipReason },
}

/// Resume waiting for a question that answered [`AskResponse::Pending`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskResumeRequest {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_limit_ms: Option<u64>,
}

/// Top-level IPC request envelope sent to the desktop daemon by `clink mcp` and the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    /// An MCP session finished its handshake.
    Hello {
        origin: OriginInfo,
    },
    Ask(AskRequest),
    AskResume(AskResumeRequest),
    NotifyDone(NotifyDoneRequest),
    /// Show the settings window.
    OpenSettings,
    /// Exit the daemon. With `restart`, waiting sessions send their questions again once a
    /// daemon is back, which is how updates keep pending questions.
    Shutdown {
        restart: bool,
    },
}

/// Top-level IPC response envelope sent from the desktop daemon back to `clink mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong {
        version: String,
    },
    Ok,
    Ask(AskResponse),
    NotifyDone(NotifyDoneResponse),
    /// The daemon is restarting: send the same request again once it is back.
    Retry,
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_request_always_shows_text_input_when_options_empty() {
        let req = AskRequest {
            request_id: "req-1".into(),
            question: "What should we name this crate?".into(),
            options: Vec::new(),
            allow_free_text: false,
            context: None,
            origin: OriginInfo::default(),
            wait_limit_ms: None,
        };
        assert!(req.shows_text_input());
    }

    #[test]
    fn ask_request_respects_allow_free_text_when_options_present() {
        let req = AskRequest {
            request_id: "req-2".into(),
            question: "Pick a corner".into(),
            options: vec![AskOption {
                id: "a".into(),
                label: "Top Right".into(),
                description: None,
            }],
            allow_free_text: false,
            context: None,
            origin: OriginInfo::default(),
            wait_limit_ms: None,
        };
        assert!(!req.shows_text_input());
    }

    #[test]
    fn ask_response_serializes_with_expected_status_shapes() {
        let answered = AskResponse::Answered {
            selected_option: Some("A".into()),
            text: None,
        };
        let json = serde_json::to_value(&answered).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "status": "answered", "selected_option": "A" })
        );

        let deferred = AskResponse::Deferred {
            reason: DeferReason::View,
        };
        assert_eq!(
            serde_json::to_value(&deferred).unwrap(),
            serde_json::json!({ "status": "deferred", "reason": "view" })
        );

        let skipped = AskResponse::Skipped {
            reason: SkipReason::OriginFocused,
        };
        assert_eq!(
            serde_json::to_value(&skipped).unwrap(),
            serde_json::json!({ "status": "skipped", "reason": "origin_focused" })
        );
    }

    #[test]
    fn ipc_envelope_round_trips() {
        let req = IpcRequest::NotifyDone(NotifyDoneRequest {
            request_id: "done-1".into(),
            summary: "Build finished".into(),
            origin: OriginInfo {
                pid: Some(42),
                hwnd: Some(999),
                app_name: Some("T3 Code".into()),
                source_label: Some("clink".into()),
                client_name: Some("codex-mcp-client".into()),
            },
        });
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: IpcRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, req);
    }
}
