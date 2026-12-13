//! Names that identify this product on the user's machine.
//!
//! Another, much older Windows program is also called Clink (a command prompt extension), so
//! everything clink MCP registers uses [`APP_ID`] instead of the bare name.

/// Name shown to people: window titles, the tray, Apps & Features.
pub const PRODUCT_NAME: &str = "clink MCP";
/// Identifier for files, registry entries, pipes and windows.
pub const APP_ID: &str = "clink-mcp";
/// Name of the folder under `%APPDATA%` holding the settings, before 1.0.
pub const LEGACY_APP_DIR: &str = "clink";
/// GitHub repository that publishes releases.
pub const REPOSITORY: &str = "nivek-sh/clink";
/// Version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Web page of the repository.
pub fn repository_url() -> String {
    format!("https://github.com/{REPOSITORY}")
}
