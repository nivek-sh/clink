//! What the daemon knows beyond the config file: pauses, recent notices, connected sessions and
//! available updates. Shared by the pipe server, the tray and the settings window.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::protocol::OriginInfo;

/// How many completion notices "Recent" keeps.
const HISTORY_LEN: usize = 15;
/// How many sessions the diagnostics remember.
const SESSIONS_LEN: usize = 12;
/// Hour "Pause until morning" resumes at, local time.
pub const MORNING_HOUR: u32 = 8;

/// A completion notice, kept in memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Local time it arrived, as `HH:MM`.
    pub time: String,
    pub summary: String,
    pub origin: OriginInfo,
    /// Not shown because notifications were paused.
    pub missed: bool,
}

/// An MCP session that talked to the daemon.
#[derive(Debug, Clone)]
pub struct Session {
    pub origin: OriginInfo,
    pub last_seen: Instant,
    pub questions: u32,
    pub notices: u32,
}

/// What a session did, for [`DaemonState::record_session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Connected,
    Asked,
    Notified,
}

/// A newer release than this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Tag, such as `v1.2.0`.
    pub tag: String,
    pub notes_url: String,
}

/// State of an update the user started.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateProgress {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading,
    Failed(String),
}

#[derive(Default)]
pub struct DaemonState {
    paused_until: Mutex<Option<(Instant, String)>>,
    history: Mutex<VecDeque<Notice>>,
    sessions: Mutex<Vec<Session>>,
    pending_questions: AtomicUsize,
    restarting: AtomicBool,
    update: Mutex<Option<UpdateInfo>>,
    update_progress: Mutex<UpdateProgress>,
    on_change: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl DaemonState {
    /// Run `callback` (e.g. to refresh the tray icon) whenever something shown in the tray changes.
    pub fn set_on_change(&self, callback: impl Fn() + Send + 'static) {
        *self.on_change.lock().unwrap() = Some(Box::new(callback));
    }

    fn changed(&self) {
        if let Some(callback) = self.on_change.lock().unwrap().as_ref() {
            callback();
        }
    }

    /// When notifications resume, as local `HH:MM`, if they are paused.
    pub fn paused_until(&self) -> Option<String> {
        let mut paused = self.paused_until.lock().unwrap();
        match &*paused {
            Some((until, _)) if Instant::now() >= *until => {
                *paused = None;
                None
            }
            Some((_, label)) => Some(label.clone()),
            None => None,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_until().is_some()
    }

    /// Pause notifications for `duration`; `label` is the local time they resume at.
    pub fn pause(&self, duration: Duration, label: String) {
        *self.paused_until.lock().unwrap() = Some((Instant::now() + duration, label));
        self.changed();
    }

    pub fn resume(&self) {
        *self.paused_until.lock().unwrap() = None;
        self.changed();
    }

    pub fn record_notice(&self, notice: Notice) {
        let mut history = self.history.lock().unwrap();
        history.push_front(notice);
        history.truncate(HISTORY_LEN);
        drop(history);
        self.changed();
    }

    /// Recent notices, newest first.
    pub fn history(&self) -> Vec<Notice> {
        self.history.lock().unwrap().iter().cloned().collect()
    }

    pub fn clear_history(&self) {
        self.history.lock().unwrap().clear();
        self.changed();
    }

    pub fn record_session(&self, origin: &OriginInfo, activity: Activity) {
        let mut sessions = self.sessions.lock().unwrap();
        let index = sessions.iter().position(|session| {
            session.origin.pid == origin.pid
                && session.origin.client_name == origin.client_name
                && session.origin.source_label == origin.source_label
        });
        let mut session = match index {
            Some(index) => sessions.remove(index),
            None => Session {
                origin: origin.clone(),
                last_seen: Instant::now(),
                questions: 0,
                notices: 0,
            },
        };
        session.origin = origin.clone();
        session.last_seen = Instant::now();
        match activity {
            Activity::Connected => {}
            Activity::Asked => session.questions += 1,
            Activity::Notified => session.notices += 1,
        }
        sessions.insert(0, session);
        sessions.truncate(SESSIONS_LEN);
    }

    /// Sessions seen since the daemon started, most recent first.
    pub fn sessions(&self) -> Vec<Session> {
        self.sessions.lock().unwrap().clone()
    }

    pub fn pending_questions(&self) -> usize {
        self.pending_questions.load(Ordering::SeqCst)
    }

    pub fn set_pending_questions(&self, count: usize) {
        if self.pending_questions.swap(count, Ordering::SeqCst) != count {
            self.changed();
        }
    }

    /// Whether the daemon is exiting so that a new one can take over.
    pub fn is_restarting(&self) -> bool {
        self.restarting.load(Ordering::SeqCst)
    }

    pub fn set_restarting(&self) {
        self.restarting.store(true, Ordering::SeqCst);
    }

    pub fn update(&self) -> Option<UpdateInfo> {
        self.update.lock().unwrap().clone()
    }

    pub fn set_update(&self, update: Option<UpdateInfo>) {
        let mut current = self.update.lock().unwrap();
        if *current != update {
            *current = update;
            drop(current);
            self.changed();
        }
    }

    pub fn update_progress(&self) -> UpdateProgress {
        self.update_progress.lock().unwrap().clone()
    }

    pub fn set_update_progress(&self, progress: UpdateProgress) {
        *self.update_progress.lock().unwrap() = progress;
        self.changed();
    }
}

/// How long to pause notifications for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseLength {
    Minutes(u32),
    /// Until the next [`MORNING_HOUR`]:00.
    UntilMorning,
}

impl PauseLength {
    pub const CHOICES: [PauseLength; 3] = [
        PauseLength::Minutes(15),
        PauseLength::Minutes(60),
        PauseLength::UntilMorning,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Minutes(60) => "1 hour".to_string(),
            Self::Minutes(minutes) => format!("{minutes} minutes"),
            Self::UntilMorning => format!("Until {MORNING_HOUR}:00"),
        }
    }

    /// Seconds to pause for and the local `HH:MM` that ends, given the seconds since local
    /// midnight.
    pub fn resolve(self, now: u32) -> (u32, String) {
        let seconds = match self {
            Self::Minutes(minutes) => minutes * 60,
            Self::UntilMorning => seconds_until_hour(now, MORNING_HOUR),
        };
        let end = (now + seconds) % (24 * 3600);
        (seconds, format!("{:02}:{:02}", end / 3600, end % 3600 / 60))
    }
}

/// Seconds from `now` (seconds since local midnight) until the next `hour:00`, never zero.
pub fn seconds_until_hour(now: u32, hour: u32) -> u32 {
    const DAY: u32 = 24 * 3600;
    let target = hour * 3600;
    match (target + DAY - now % DAY) % DAY {
        0 => DAY,
        seconds => seconds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_expire() {
        let state = DaemonState::default();
        assert!(!state.is_paused());
        state.pause(Duration::from_secs(60), "10:00".into());
        assert_eq!(state.paused_until().as_deref(), Some("10:00"));
        state.pause(Duration::ZERO, "now".into());
        assert!(!state.is_paused());
    }

    #[test]
    fn pause_lengths_end_at_a_local_time() {
        let ten_past_eleven = 23 * 3600 + 10 * 60;
        assert_eq!(
            PauseLength::Minutes(60).resolve(ten_past_eleven),
            (3600, "00:10".to_string())
        );
        assert_eq!(
            PauseLength::UntilMorning.resolve(ten_past_eleven),
            (8 * 3600 + 50 * 60, "08:00".to_string())
        );
        assert_eq!(PauseLength::Minutes(15).label(), "15 minutes");
    }

    #[test]
    fn morning_is_always_ahead() {
        assert_eq!(seconds_until_hour(7 * 3600, 8), 3600);
        assert_eq!(seconds_until_hour(8 * 3600, 8), 24 * 3600);
        assert_eq!(seconds_until_hour(23 * 3600, 8), 9 * 3600);
    }

    #[test]
    fn history_and_sessions_stay_short_and_newest_first() {
        let state = DaemonState::default();
        for index in 0..20 {
            state.record_notice(Notice {
                time: "12:00".into(),
                summary: format!("notice {index}"),
                origin: OriginInfo::default(),
                missed: false,
            });
        }
        let history = state.history();
        assert_eq!(history.len(), HISTORY_LEN);
        assert_eq!(history[0].summary, "notice 19");

        let origin = |pid| OriginInfo {
            pid: Some(pid),
            ..OriginInfo::default()
        };
        state.record_session(&origin(1), Activity::Connected);
        state.record_session(&origin(2), Activity::Asked);
        state.record_session(&origin(1), Activity::Notified);
        let sessions = state.sessions();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].origin.pid, Some(1));
        assert_eq!(sessions[0].notices, 1);
        assert_eq!(sessions[1].questions, 1);
    }
}
