/// Metadata identifying the host application that spawned `clink mcp`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OriginInfo {
    /// Process ID of the originating GUI application, if detected.
    pub pid: Option<u32>,
    /// Native window handle (HWND on Windows) encoded as an integer, if resolved.
    pub hwnd: Option<isize>,
    /// Display name of the originating app or session (e.g., "T3 Code", "Windows Terminal").
    pub app_name: Option<String>,
    /// Working directory or project label for the calling agent session.
    pub source_label: Option<String>,
}

/// A selectable option presented on an `ask` card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// Payload sent from `clink mcp` to the daemon when an agent invokes `ask`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskRequest {
    pub request_id: String,
    pub question: String,
    pub options: Vec<AskOption>,
    pub allow_free_text: bool,
    pub context: Option<String>,
    pub origin: OriginInfo,
}

impl AskRequest {
    /// Returns true if the card should render a free-text input field.
    pub fn shows_text_input(&self) -> bool {
        self.allow_free_text || self.options.is_empty()
    }
}

/// Reason why a user deferred an `ask` card back to the originating app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferReason {
    /// User clicked the "View" button to focus the originating app.
    View,
    /// User clicked the "Close (x)" button to dismiss without switching windows.
    Dismissed,
}

/// Reason why clink skipped showing a card without waiting for user action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The originating app is already the active foreground window.
    OriginFocused,
}

/// Result returned from the daemon to `clink mcp` for an `ask` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskResponse {
    Answered {
        selected_option: Option<String>,
        text: Option<String>,
    },
    Deferred {
        reason: DeferReason,
    },
    Disabled,
    Skipped {
        reason: SkipReason,
    },
}

/// Payload sent from `clink mcp` to the daemon when an agent invokes `notify_done`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyDoneRequest {
    pub request_id: String,
    pub summary: String,
    pub origin: OriginInfo,
}

/// Result returned for a `notify_done` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyDoneResponse {
    Shown,
    Disabled,
    Skipped { reason: SkipReason },
}

#[cfg(test)]
mod tests {
    use super::{AskOption, AskRequest, OriginInfo};

    #[test]
    fn ask_request_always_shows_text_input_when_options_empty() {
        let req = AskRequest {
            request_id: "req-1".into(),
            question: "What should we name this crate?".into(),
            options: Vec::new(),
            allow_free_text: false,
            context: None,
            origin: OriginInfo::default(),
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
        };
        assert!(!req.shows_text_input());
    }
}
