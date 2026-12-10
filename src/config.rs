/// Screen corner where stacked overlay cards are anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Corner {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl Corner {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::TopLeft => "top-left",
            Self::BottomRight => "bottom-right",
            Self::BottomLeft => "bottom-left",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "top-right" => Some(Self::TopRight),
            "top-left" => Some(Self::TopLeft),
            "bottom-right" => Some(Self::BottomRight),
            "bottom-left" => Some(Self::BottomLeft),
            _ => None,
        }
    }
}

/// Human-only configuration persisted locally and never exposed via MCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Master switch for displaying overlay notifications.
    pub enabled: bool,
    /// Corner of the monitor where cards appear.
    pub position: Corner,
    /// Seconds before `notify_done` cards auto-dismiss.
    pub done_timeout_secs: u64,
    /// Whether to play a notification sound during exclusive fullscreen games.
    pub exclusive_fullscreen_sound: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            position: Corner::TopRight,
            done_timeout_secs: 6,
            exclusive_fullscreen_sound: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Corner};

    #[test]
    fn default_config_matches_design() {
        let cfg = Config::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.position, Corner::TopRight);
        assert_eq!(cfg.done_timeout_secs, 6);
        assert!(cfg.exclusive_fullscreen_sound);
    }

    #[test]
    fn corner_round_trips() {
        for corner in [
            Corner::TopRight,
            Corner::TopLeft,
            Corner::BottomRight,
            Corner::BottomLeft,
        ] {
            assert_eq!(Corner::parse(corner.as_str()), Some(corner));
        }
        assert_eq!(Corner::parse("center"), None);
    }
}
