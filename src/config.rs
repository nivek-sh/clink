use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::app::{APP_ID, LEGACY_APP_DIR};

/// Environment variable allowing tests or advanced setups to override the config file path.
pub const CONFIG_PATH_ENV: &str = "CLINK_CONFIG_PATH";

/// Screen corner where stacked overlay cards are anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopRight,
        Corner::TopLeft,
        Corner::BottomRight,
        Corner::BottomLeft,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::TopLeft => "top-left",
            Self::BottomRight => "bottom-right",
            Self::BottomLeft => "bottom-left",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::TopRight => "Top Right",
            Self::TopLeft => "Top Left",
            Self::BottomRight => "Bottom Right",
            Self::BottomLeft => "Bottom Left",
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

/// Which monitor shows the cards.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MonitorChoice {
    /// The monitor Windows calls the main display.
    #[default]
    Primary,
    /// The monitor under the mouse pointer when the first card appears.
    Cursor,
    /// The monitor showing the window you are using when the first card appears.
    ActiveWindow,
    /// A specific monitor, by its device name (e.g. `\\.\DISPLAY2`). Falls back to the primary
    /// monitor while it is disconnected.
    Display(String),
}

impl MonitorChoice {
    pub fn as_config_value(&self) -> &str {
        match self {
            Self::Primary => "primary",
            Self::Cursor => "cursor",
            Self::ActiveWindow => "active-window",
            Self::Display(name) => name,
        }
    }

    pub fn from_config_value(value: &str) -> Option<Self> {
        match value.trim() {
            "primary" => Some(Self::Primary),
            "cursor" => Some(Self::Cursor),
            "active-window" => Some(Self::ActiveWindow),
            name if name.starts_with(r"\\.\") => Some(Self::Display(name.to_string())),
            _ => None,
        }
    }
}

impl Serialize for MonitorChoice {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_config_value())
    }
}

impl<'de> Deserialize<'de> for MonitorChoice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::from_config_value(&value).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown monitor '{value}' (expected \"primary\", \"cursor\", \"active-window\" or a display name such as \"\\\\.\\DISPLAY2\")"
            ))
        })
    }
}

/// Allowed range for [`Config::done_timeout_secs`].
pub const DONE_TIMEOUT_RANGE: std::ops::RangeInclusive<u64> = 1..=600;

/// Human-only configuration persisted locally at `%APPDATA%\clink-mcp\config.toml`
/// and never readable or writable via MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Master switch for displaying overlay notifications.
    pub enabled: bool,
    /// Corner of the monitor where cards appear.
    pub position: Corner,
    /// Monitor where cards appear.
    pub monitor: MonitorChoice,
    /// Seconds a `notify_done` card stays visible.
    pub done_timeout_secs: u64,
    /// Whether to play a notification sound during exclusive fullscreen games.
    pub exclusive_fullscreen_sound: bool,
    /// Whether to look for new releases once a day.
    pub check_for_updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            position: Corner::TopRight,
            monitor: MonitorChoice::Primary,
            done_timeout_secs: 6,
            exclusive_fullscreen_sound: true,
            check_for_updates: true,
        }
    }
}

/// A config file that could only be read in part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProblem(pub String);

impl std::fmt::Display for ConfigProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Config {
    /// Serialize the configuration into human-friendly TOML with inline guidance.
    pub fn to_toml_string(&self) -> String {
        format!(
            "\
# clink MCP settings. Only you can change them: AI agents cannot read or modify this file.
# You can also change them from the tray icon: Settings.

# Show cards at all.
enabled = {}
# Corner: \"top-right\", \"top-left\", \"bottom-right\" or \"bottom-left\".
position = {:?}
# Monitor: \"primary\", \"cursor\", \"active-window\" or a display name such as \"\\\\.\\DISPLAY2\".
monitor = {}
# Seconds a completion notice stays visible ({}-{}).
done_timeout_secs = {}
# Beep when a card arrives while a game runs in exclusive fullscreen.
exclusive_fullscreen_sound = {}
# Look for new versions once a day.
check_for_updates = {}
",
            self.enabled,
            self.position.as_str(),
            toml::Value::String(self.monitor.as_config_value().to_string()),
            DONE_TIMEOUT_RANGE.start(),
            DONE_TIMEOUT_RANGE.end(),
            self.done_timeout_secs,
            self.exclusive_fullscreen_sound,
            self.check_for_updates,
        )
    }

    /// Parse TOML text into a [`Config`], filling omitted fields with defaults. Strict: any
    /// invalid value is an error.
    pub fn from_toml_str(content: &str) -> Result<Self, toml::de::Error> {
        let config: Self = toml::from_str(content)?;
        if !DONE_TIMEOUT_RANGE.contains(&config.done_timeout_secs) {
            return Err(serde::de::Error::custom(format!(
                "done_timeout_secs must be between {} and {}",
                DONE_TIMEOUT_RANGE.start(),
                DONE_TIMEOUT_RANGE.end()
            )));
        }
        Ok(config)
    }

    /// Parse TOML text keeping every setting that is valid, so one typo never resets the
    /// others (such as turning notifications back on). Fails only when the text is not TOML.
    pub fn from_toml_lenient(content: &str) -> Result<(Self, Vec<ConfigProblem>), toml::de::Error> {
        let table: toml::Table = toml::from_str(content)?;
        let mut config = Self::default();
        let mut problems = Vec::new();

        fn take<T: serde::de::DeserializeOwned>(
            key: &str,
            value: &toml::Value,
            slot: &mut T,
            problems: &mut Vec<ConfigProblem>,
        ) {
            match value.clone().try_into::<T>() {
                Ok(parsed) => *slot = parsed,
                Err(err) => {
                    let reason = err.to_string();
                    let reason = reason.trim();
                    problems.push(ConfigProblem(format!("{key}: {reason}")));
                }
            }
        }

        for (key, value) in &table {
            match key.as_str() {
                "enabled" => take(key, value, &mut config.enabled, &mut problems),
                "position" => take(key, value, &mut config.position, &mut problems),
                "monitor" => take(key, value, &mut config.monitor, &mut problems),
                "done_timeout_secs" => {
                    let mut seconds = config.done_timeout_secs;
                    take(key, value, &mut seconds, &mut problems);
                    if DONE_TIMEOUT_RANGE.contains(&seconds) {
                        config.done_timeout_secs = seconds;
                    } else {
                        problems.push(ConfigProblem(format!(
                            "done_timeout_secs: must be between {} and {}",
                            DONE_TIMEOUT_RANGE.start(),
                            DONE_TIMEOUT_RANGE.end()
                        )));
                    }
                }
                "exclusive_fullscreen_sound" => take(
                    key,
                    value,
                    &mut config.exclusive_fullscreen_sound,
                    &mut problems,
                ),
                "check_for_updates" => {
                    take(key, value, &mut config.check_for_updates, &mut problems)
                }
                other => problems.push(ConfigProblem(format!("unknown setting '{other}'"))),
            }
        }
        Ok((config, problems))
    }

    /// Persist this configuration to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_toml_string())
    }
}

/// What reading the config file at startup found.
#[derive(Debug)]
struct Loaded {
    config: Config,
    problems: Vec<ConfigProblem>,
    /// The file did not exist and was created with defaults.
    created: bool,
}

/// Load configuration from `path`.
///
/// - A missing file is created with defaults.
/// - Invalid settings keep their defaults while every valid one is used.
/// - A file that is not valid TOML at all is never overwritten; the last settings that loaded
///   correctly ([`backup_path`]) are used instead, or the defaults if there are none.
fn load(path: &Path) -> Loaded {
    match fs::read_to_string(path) {
        Ok(content) => match Config::from_toml_lenient(&content) {
            Ok((config, problems)) => {
                if problems.is_empty() {
                    save_backup(path, &config);
                }
                Loaded {
                    config,
                    problems,
                    created: false,
                }
            }
            Err(err) => {
                let backup = fs::read_to_string(backup_path(path))
                    .ok()
                    .and_then(|text| Config::from_toml_str(&text).ok());
                let fallback = if backup.is_some() {
                    "using the last settings that worked"
                } else {
                    "using the default settings"
                };
                Loaded {
                    config: backup.unwrap_or_default(),
                    problems: vec![ConfigProblem(format!(
                        "{} is not valid ({}); {fallback}",
                        path.display(),
                        err.message()
                    ))],
                    created: false,
                }
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let config = Config::default();
            if let Err(save_err) = config.save(path) {
                eprintln!(
                    "clink warning: could not write default config to '{}': {save_err}",
                    path.display()
                );
            }
            Loaded {
                config,
                problems: Vec::new(),
                created: true,
            }
        }
        Err(err) => Loaded {
            config: Config::default(),
            problems: vec![ConfigProblem(format!(
                "could not read {} ({err}); using the default settings",
                path.display()
            ))],
            created: false,
        },
    }
}

/// Copy of the last settings that loaded without problems, next to `config.toml`.
pub fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name("config.backup.toml")
}

fn save_backup(path: &Path, config: &Config) {
    let text = format!(
        "# The last settings clink MCP read without errors. It uses them while config.toml is not valid.\n# Edit config.toml instead of this file.\n\n{}",
        config.to_toml_string()
    );
    let backup = backup_path(path);
    if fs::read_to_string(&backup).ok().as_deref() != Some(text.as_str()) {
        let _ = fs::write(backup, text);
    }
}

/// Resolve the default human-only configuration path (`%APPDATA%\clink-mcp\config.toml` on
/// Windows), or honor `CLINK_CONFIG_PATH` when set.
pub fn default_config_path() -> PathBuf {
    if let Ok(custom) = std::env::var(CONFIG_PATH_ENV) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    app_data_dir(APP_ID).join("config.toml")
}

fn app_data_dir(name: &str) -> PathBuf {
    for variable in ["APPDATA", "USERPROFILE", "HOME"] {
        if let Ok(value) = std::env::var(variable) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                let base = PathBuf::from(trimmed);
                return if variable == "APPDATA" {
                    base.join(name)
                } else {
                    base.join(".config").join(name)
                };
            }
        }
    }
    PathBuf::from(name)
}

/// Move the settings of versions before 1.0 (`%APPDATA%\clink\config.toml`) to the new folder.
///
/// Only a file that holds clink MCP settings is moved, and never over existing new settings.
pub fn migrate_legacy_config() {
    if std::env::var_os(CONFIG_PATH_ENV).is_some() {
        return;
    }
    migrate_config(
        &app_data_dir(LEGACY_APP_DIR).join("config.toml"),
        &default_config_path(),
    );
}

fn migrate_config(legacy: &Path, path: &Path) {
    if path.exists() {
        return;
    }
    let Ok(content) = fs::read_to_string(legacy) else {
        return;
    };
    let ours = toml::from_str::<toml::Table>(&content).is_ok_and(|table| {
        !table.is_empty()
            && table.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "enabled" | "position" | "done_timeout_secs" | "exclusive_fullscreen_sound"
                )
            })
    });
    if !ours {
        return;
    }
    let moved = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(path, &content));
    if moved.is_ok() {
        let _ = fs::remove_file(legacy);
        if let Some(dir) = legacy.parent() {
            // Only succeeds when the folder is empty.
            let _ = fs::remove_dir(dir);
        }
    }
}

#[derive(Debug)]
struct StoreState {
    config: Config,
    last_modified: Option<SystemTime>,
    problems: Vec<ConfigProblem>,
}

/// Thread-safe, disk-backed store for human-only configuration.
///
/// Automatically detects external human edits to `config.toml` via file modification timestamps
/// and persists tray and settings window changes back to disk.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
    created: bool,
    state: Arc<RwLock<StoreState>>,
}

impl ConfigStore {
    /// Load (or initialize) the config file at `path`.
    pub fn open(path: PathBuf) -> Self {
        let loaded = load(&path);
        let last_modified = file_mtime(&path);
        Self {
            path,
            created: loaded.created,
            state: Arc::new(RwLock::new(StoreState {
                config: loaded.config,
                last_modified,
                problems: loaded.problems,
            })),
        }
    }

    /// Return the underlying `config.toml` file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file did not exist yet and was created by [`ConfigStore::open`].
    pub fn was_created(&self) -> bool {
        self.created
    }

    /// What is wrong with the file as it was last read, if anything.
    pub fn problems(&self) -> Vec<ConfigProblem> {
        self.state
            .read()
            .map(|guard| guard.problems.clone())
            .unwrap_or_default()
    }

    /// Ensure the file exists on disk (re-creating it with current settings if removed).
    pub fn ensure_file_exists(&self) -> io::Result<()> {
        if !self.path.exists() {
            let cfg = self.current();
            cfg.save(&self.path)?;
            if let Ok(mut guard) = self.state.write() {
                guard.last_modified = file_mtime(&self.path);
            }
        }
        Ok(())
    }

    /// Return a snapshot of the current config without hitting disk.
    pub fn current(&self) -> Config {
        self.state
            .read()
            .map(|guard| guard.config.clone())
            .unwrap_or_default()
    }

    /// Check if `config.toml` changed on disk since the last load/save and reload it if so.
    /// Returns the latest config snapshot.
    pub fn current_fresh(&self) -> Config {
        let disk_mtime = file_mtime(&self.path);
        let needs_reload = self
            .state
            .read()
            .map(|guard| disk_mtime.is_some() && disk_mtime != guard.last_modified)
            .unwrap_or(false);

        if needs_reload {
            self.reload()
        } else {
            self.current()
        }
    }

    /// Force a reload from disk. Valid settings apply; invalid ones keep their current value, and
    /// a file that is not TOML at all changes nothing.
    pub fn reload(&self) -> Config {
        let Ok(content) = fs::read_to_string(&self.path) else {
            return self.current();
        };
        let mtime = file_mtime(&self.path);
        let Ok(mut guard) = self.state.write() else {
            return Config::default();
        };
        guard.last_modified = mtime;
        match Config::from_toml_lenient(&content) {
            Ok((parsed, problems)) => {
                let table: toml::Table = toml::from_str(&content).unwrap_or_default();
                let mut next = guard.config.clone();
                // Keep the current value of each setting that is wrong in the file.
                let bad = |key: &str| problems.iter().any(|p| p.0.starts_with(&format!("{key}:")));
                macro_rules! apply {
                    ($($field:ident),*) => {$(
                        let key = stringify!($field);
                        if !bad(key) {
                            next.$field = if table.contains_key(key) {
                                parsed.$field.clone()
                            } else {
                                Config::default().$field
                            };
                        }
                    )*};
                }
                apply!(
                    enabled,
                    position,
                    monitor,
                    done_timeout_secs,
                    exclusive_fullscreen_sound,
                    check_for_updates
                );
                if problems.is_empty() {
                    save_backup(&self.path, &next);
                }
                guard.config = next;
                guard.problems = problems;
            }
            Err(err) => {
                guard.problems = vec![ConfigProblem(format!(
                    "{} is not valid ({}); your previous settings stay in use",
                    self.path.display(),
                    err.message()
                ))];
            }
        }
        guard.config.clone()
    }

    /// Apply a human-initiated mutation (e.g. from the system tray), persist it to disk,
    /// and return the updated [`Config`].
    ///
    /// The file is re-read first so manual edits are never overwritten with stale values. If the
    /// file exists but is not valid, nothing is written and an `InvalidData` error is returned.
    pub fn update<F>(&self, mutate: F) -> io::Result<Config>
    where
        F: FnOnce(&mut Config),
    {
        let mut guard = self
            .state
            .write()
            .map_err(|_| io::Error::other("config lock poisoned"))?;
        let mut next = match fs::read_to_string(&self.path) {
            Ok(content) => Config::from_toml_str(&content)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => guard.config.clone(),
            Err(err) => return Err(err),
        };
        mutate(&mut next);
        next.save(&self.path)?;
        save_backup(&self.path, &next);
        guard.config = next.clone();
        guard.problems.clear();
        guard.last_modified = file_mtime(&self.path);
        Ok(next)
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_path(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("clink-config-test-{tag}-{}", uuid::Uuid::new_v4()))
            .join("config.toml")
    }

    #[test]
    fn default_config_matches_design() {
        let cfg = Config::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.position, Corner::TopRight);
        assert_eq!(cfg.monitor, MonitorChoice::Primary);
        assert_eq!(cfg.done_timeout_secs, 6);
        assert!(cfg.exclusive_fullscreen_sound);
        assert!(cfg.check_for_updates);
    }

    #[test]
    fn corner_and_monitor_round_trip() {
        for corner in Corner::ALL {
            assert_eq!(Corner::parse(corner.as_str()), Some(corner));
        }
        assert_eq!(Corner::parse("center"), None);
        for monitor in [
            MonitorChoice::Primary,
            MonitorChoice::Cursor,
            MonitorChoice::ActiveWindow,
            MonitorChoice::Display(r"\\.\DISPLAY2".into()),
        ] {
            assert_eq!(
                MonitorChoice::from_config_value(monitor.as_config_value()),
                Some(monitor)
            );
        }
        assert_eq!(MonitorChoice::from_config_value("left"), None);
    }

    #[test]
    fn toml_round_trip_and_partial_defaults() {
        let custom = Config {
            enabled: false,
            position: Corner::BottomLeft,
            monitor: MonitorChoice::Display(r"\\.\DISPLAY3".into()),
            done_timeout_secs: 12,
            exclusive_fullscreen_sound: false,
            check_for_updates: false,
        };
        let toml_text = custom.to_toml_string();
        let parsed = Config::from_toml_str(&toml_text).expect("valid toml");
        assert_eq!(parsed, custom);

        let partial = Config::from_toml_str("position = \"top-left\"\n").expect("partial toml");
        assert!(partial.enabled);
        assert_eq!(partial.position, Corner::TopLeft);
        assert_eq!(partial.done_timeout_secs, 6);
        assert!(partial.exclusive_fullscreen_sound);
        assert!(Config::from_toml_str("done_timeout_secs = 0").is_err());
    }

    #[test]
    fn one_bad_setting_does_not_reset_the_others() {
        let (config, problems) = Config::from_toml_lenient(
            "enabled = false\nposition = \"middle\"\ndone_timeout_secs = 9000\ncolour = 1\n",
        )
        .unwrap();
        assert!(!config.enabled, "a valid setting must survive");
        assert_eq!(config.position, Corner::TopRight);
        assert_eq!(config.done_timeout_secs, 6);
        let problems: Vec<_> = problems.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(
            problems.iter().any(|p| p.starts_with("position:")),
            "{problems:?}"
        );
        assert!(Config::from_toml_lenient("enabled = [").is_err());
    }

    #[test]
    fn a_broken_file_uses_the_last_settings_that_worked_without_overwriting_it() {
        let path = temp_config_path("create");
        let store = ConfigStore::open(path.clone());
        assert!(store.was_created());
        assert_eq!(store.current(), Config::default());

        store.update(|cfg| cfg.enabled = false).unwrap();
        let broken = "enabled = [not valid";
        fs::write(&path, broken).unwrap();

        let reopened = ConfigStore::open(path.clone());
        assert!(!reopened.was_created());
        assert!(!reopened.current().enabled, "must not turn cards back on");
        assert_eq!(reopened.problems().len(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn config_store_updates_and_reloads_external_edits() {
        let path = temp_config_path("store");
        let store = ConfigStore::open(path.clone());
        assert!(store.current().enabled);

        let updated = store
            .update(|cfg| {
                cfg.enabled = false;
                cfg.position = Corner::BottomRight;
            })
            .expect("save failed");
        assert!(!updated.enabled);
        assert_eq!(updated.position, Corner::BottomRight);

        // Simulate external human edit.
        let edited = Config {
            enabled: true,
            position: Corner::TopLeft,
            monitor: MonitorChoice::Cursor,
            done_timeout_secs: 9,
            exclusive_fullscreen_sound: false,
            check_for_updates: true,
        };
        edited.save(&path).unwrap();
        let reloaded = store.reload();
        assert_eq!(reloaded, edited);
        assert_eq!(store.current(), edited);

        // A bad value keeps the current one; the rest of the edit applies.
        fs::write(&path, "enabled = \"no\"\ndone_timeout_secs = 20\n").unwrap();
        let partly = store.reload();
        assert!(partly.enabled);
        assert_eq!(partly.done_timeout_secs, 20);
        assert_eq!(partly.position, Corner::TopRight, "omitted means default");
        assert_eq!(store.problems().len(), 1);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn config_store_update_keeps_manual_edits_and_never_clobbers_invalid_files() {
        let path = temp_config_path("update");
        let store = ConfigStore::open(path.clone());

        fs::write(&path, "done_timeout_secs = 30\n").unwrap();
        let updated = store
            .update(|cfg| cfg.enabled = false)
            .expect("save failed");
        assert_eq!(updated.done_timeout_secs, 30);
        assert!(!updated.enabled);

        let broken = "enabled = maybe";
        fs::write(&path, broken).unwrap();
        let err = store.update(|cfg| cfg.enabled = true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn legacy_settings_move_once_and_only_when_they_are_ours() {
        let root = temp_config_path("legacy");
        let root = root.parent().unwrap();
        let legacy = root.join("clink").join("config.toml");
        let path = root.join("clink-mcp").join("config.toml");

        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "clink.autoupdate = true\n").unwrap();
        migrate_config(&legacy, &path);
        assert!(!path.exists(), "someone else's file must stay");

        fs::write(&legacy, "enabled = false\n").unwrap();
        migrate_config(&legacy, &path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "enabled = false\n");
        assert!(!legacy.parent().unwrap().exists());

        let _ = fs::remove_dir_all(root);
    }
}
