# Changelog

All notable changes to clink MCP are listed here. Versions follow
[Semantic Versioning](https://semver.org): the MCP tools, their results and the command line are
the public interface.

## [1.0.1] - 2026-12-13

### Changed

- New logo for the executable, the setup program and the tray icon.

## [1.0.0] - 2026-12-13

### Added

- Setup program for the current user, with Start menu entry, **Settings → Apps** entry and an
  option to start with Windows; also a portable zip.
- Install from PowerShell with `install.ps1`, the newest release or a specific one (`-Version`).
  It checks the release's minisign signature and SHA-256 checksum before running anything.
- Updates from inside clink, checked once a day (can be turned off) and installed only when you
  click **Install**, after the same checks. Questions agents are waiting on survive the update.
- Settings window: General, Appearance, Notifications, Integrations and About. It opens on first
  start to help connect AI apps, with copyable setup for Claude Code, T3 Code and Codex, a list of
  connected agents, and test cards.
- Pause notifications for 15 minutes, 1 hour or until tomorrow morning.
- **Recent** notices, including the ones missed while paused.
- Choose the monitor: primary, the one with the mouse, the one with the active window, or a
  specific display. Cards follow each monitor's scale.
- Keyboard control of cards: `1`–`9`, arrows, `Tab`, `Enter`, `Esc`.
- The tray icon shows how many questions are open, and an amber badge while paused.
- `ask` returns `pending` with a `question_id` before a client's time limit runs out (Codex cancels
  tool calls after 60 seconds); calling `ask` with that id keeps waiting on the same card.
  `clink.exe mcp --max-wait <seconds>` sets the limit for other clients.
- `clink.exe quit [--restart]` and `clink.exe --background`.

### Changed

- Renamed to **clink MCP**, installed as `clink-mcp`, to avoid confusion with Clink for cmd.exe.
  Settings move from `%APPDATA%\clink` to `%APPDATA%\clink-mcp` by themselves, and the setup
  program replaces a 0.1.0 installation.
- A setting with a bad value in `config.toml` keeps its last good value instead of resetting
  every setting, and the problem is shown in the tray and the settings window. A file that cannot
  be read at all falls back to `config.backup.toml`.
- Done notices no longer run out while a game is in exclusive fullscreen.
- `ask` rejects options with duplicate ids or empty labels, and more than 20 options.
- `clink.exe mcp` reconnects when clink restarts instead of failing the call.

### Removed

- `scripts/install.ps1`; use the setup program, `install.ps1`, or
  `scripts/install-from-source.ps1` for your own builds.

## [0.1.0] - 2026-12-12

First version, built from source and installed with a script: the `ask` and `notify_done` MCP
tools, always-on-top cards that do not take focus, a tray app with human-only settings, start with
Windows, and an optional UIAccess installation.

[1.0.1]: https://github.com/nivek-sh/clink/releases/tag/v1.0.1
[1.0.0]: https://github.com/nivek-sh/clink/releases/tag/v1.0.0
[0.1.0]: https://github.com/nivek-sh/clink/commit/2f59721
