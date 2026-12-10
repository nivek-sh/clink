use super::FullscreenState;
use crate::protocol::OriginInfo;

/// Detect the originating GUI application by walking parent processes.
/// Implemented in Phase 1.
pub fn detect_origin() -> OriginInfo {
    OriginInfo::default()
}

/// Check whether the originating app currently holds foreground focus.
/// Implemented in Phase 1.
pub fn is_origin_focused(_origin: &OriginInfo) -> bool {
    false
}

/// Query whether Windows is currently in an exclusive fullscreen DirectX session.
/// Implemented in Phase 1 via `SHQueryUserNotificationState`.
pub fn query_fullscreen_state() -> FullscreenState {
    FullscreenState::Normal
}

/// Bring the originating application window to the foreground.
/// Implemented in Phase 1 / Phase 3.
pub fn focus_origin_window(_origin: &OriginInfo) -> bool {
    false
}
