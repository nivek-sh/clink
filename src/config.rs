use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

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

/// Human-only configuration persisted locally at `%APPDATA%\clink\config.toml`
/// and never readable or writable via MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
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

impl Config {
    /// Serialize the configuration into human-friendly TOML with inline guidance.
    pub fn to_toml_string(&self) -> String {
        format!(
            "\
# clink human-only configuration (never accessible to AI agents via MCP)
# Valid positions: \"top-right\", \"top-left\", \"bottom-right\", \"bottom-left\"

enabled = {}
position = {:?}
done_timeout_secs = {}
exclusive_fullscreen_sound = {}
",
            self.enabled,
            self.position.as_str(),
            self.done_timeout_secs,
            self.exclusive_fullscreen_sound,
        )
    }

    /// Parse TOML text into a [`Config`], filling omitted fields with defaults.
    pub fn from_toml_str(content: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(content)
    }

    /// Persist this configuration to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_toml_string())
    }

    /// Load configuration from `path`.
    ///
    /// - If the file does not exist, creates it with defaults and returns [`Config::default()`].
    /// - If the file exists but cannot be parsed, logs a warning to `stderr` without overwriting
    ///   the user's file and falls back to [`Config::default()`].
    pub fn load_or_create(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(content) => match Self::from_toml_str(&content) {
                Ok(cfg) => cfg,
                Err(err) => {
                    eprintln!(
                        "clink warning: invalid config at '{}': {err}; using defaults",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let default_cfg = Self::default();
                if let Err(save_err) = default_cfg.save(path) {
                    eprintln!(
                        "clink warning: could not write default config to '{}': {save_err}",
                        path.display()
                    );
                }
                default_cfg
            }
            Err(err) => {
                eprintln!(
                    "clink warning: could not read config at '{}': {err}; using defaults",
                    path.display()
                );
                Self::default()
            }
        }
    }
}

/// Resolve the default human-only configuration path (`%APPDATA%\clink\config.toml` on Windows),
/// or honor `CLINK_CONFIG_PATH` when set.
pub fn default_config_path() -> PathBuf {
    if let Ok(custom) = std::env::var(CONFIG_PATH_ENV) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("clink").join("config.toml");
        }
    }

    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".config")
                .join("clink")
                .join("config.toml");
        }
    }

    PathBuf::from("clink.toml")
}

#[derive(Debug)]
struct StoreState {
    config: Config,
    last_modified: Option<SystemTime>,
}

/// Thread-safe, disk-backed store for human-only configuration.
///
/// Automatically detects external human edits to `config.toml` via file modification timestamps
/// and persists tray-menu mutations back to disk.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
    state: Arc<RwLock<StoreState>>,
}

impl ConfigStore {
    /// Load (or initialize) the config file at `path`.
    pub fn open(path: PathBuf) -> Self {
        let config = Config::load_or_create(&path);
        let last_modified = file_mtime(&path);
        Self {
            path,
            state: Arc::new(RwLock::new(StoreState {
                config,
                last_modified,
            })),
        }
    }

    /// Return the underlying `config.toml` file path.
    pub fn path(&self) -> &Path {
        &self.path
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

    /// Force a reload from disk. If the file is temporarily invalid, preserves the last good config.
    pub fn reload(&self) -> Config {
        match fs::read_to_string(&self.path) {
            Ok(content) => match Config::from_toml_str(&content) {
                Ok(parsed) => {
                    let mtime = file_mtime(&self.path);
                    if let Ok(mut guard) = self.state.write() {
                        guard.config = parsed.clone();
                        guard.last_modified = mtime;
                    }
                    parsed
                }
                Err(err) => {
                    eprintln!(
                        "clink warning: ignoring invalid config edit at '{}': {err}",
                        self.path.display()
                    );
                    self.current()
                }
            },
            Err(_) => self.current(),
        }
    }

    /// Apply a human-initiated mutation (e.g. from the system tray), persist it to disk,
    /// and return the updated [`Config`].
    ///
    /// The file is re-read first so manual edits are never overwritten with stale values. If the
    /// file exists but is not valid TOML, nothing is written and an `InvalidData` error is returned.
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
        guard.config = next.clone();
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
        assert_eq!(cfg.done_timeout_secs, 6);
        assert!(cfg.exclusive_fullscreen_sound);
    }

    #[test]
    fn corner_round_trips() {
        for corner in Corner::ALL {
            assert_eq!(Corner::parse(corner.as_str()), Some(corner));
        }
        assert_eq!(Corner::parse("center"), None);
    }

    #[test]
    fn toml_round_trip_and_partial_defaults() {
        let custom = Config {
            enabled: false,
            position: Corner::BottomLeft,
            done_timeout_secs: 12,
            exclusive_fullscreen_sound: false,
        };
        let toml_text = custom.to_toml_string();
        let parsed = Config::from_toml_str(&toml_text).expect("valid toml");
        assert_eq!(parsed, custom);

        let partial = Config::from_toml_str("position = \"top-left\"\n").expect("partial toml");
        assert!(partial.enabled);
        assert_eq!(partial.position, Corner::TopLeft);
        assert_eq!(partial.done_timeout_secs, 6);
        assert!(partial.exclusive_fullscreen_sound);
    }

    #[test]
    fn load_or_create_writes_default_and_handles_invalid_toml() {
        let path = temp_config_path("create");
        assert!(!path.exists());

        let loaded = Config::load_or_create(&path);
        assert_eq!(loaded, Config::default());
        assert!(path.exists());

        // Corrupt the file and verify fallback without overwriting the user's file.
        let broken = "position = [not valid";
        fs::write(&path, broken).unwrap();
        let fallback = Config::load_or_create(&path);
        assert_eq!(fallback, Config::default());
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
            done_timeout_secs: 9,
            exclusive_fullscreen_sound: false,
        };
        edited.save(&path).unwrap();
        let reloaded = store.reload();
        assert_eq!(reloaded, edited);
        assert_eq!(store.current(), edited);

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
}
