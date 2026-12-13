# clink MCP — Architecture & Design

This document captures the architectural decisions behind **clink MCP**, a Windows desktop overlay and MCP server built in Rust. Inside the code and this document it is called clink; its install identifier is `clink-mcp`.

## 1. Goals & Non-Goals

### Goals
- Surface AI agent questions and completion notices as always-on-top floating cards without interrupting the user's current activity (e.g., borderless fullscreen games, videos, browsing).
- Let the user answer questions (free text, multiple choice, or both) directly from the overlay, defer to the originating app via **View**, or dismiss via **Close (✕)**.
- Keep configuration strictly human-owned and never modifiable by AI models through MCP.
- Ship as a single native Windows executable (`clink.exe`) written entirely in Rust (`gpui` + `rmcp`).

### Non-Goals
- DLL injection or graphics-API hooking into exclusive-fullscreen games (unsafe with anti-cheat systems such as Vanguard, EAC, and BattlEye).
- Privilege-escalation hacks (such as stealing tokens from `winlogon.exe`) to force z-order bands.
- Focusing a specific terminal tab or deep-linking into a specific thread when pressing **View** (bringing the originating application window to the foreground is sufficient for v1).
- Cross-platform Linux/macOS UI (platform code stays isolated under `platform::windows` so other OSes could be added later).
- Mobile companions, cloud relays, accounts or themes.

---

## 2. Single-Binary Architecture

clink compiles to a single executable, `clink.exe`, operating in two modes:

| Invocation | Role | Lifecycle |
|---|---|---|
| `clink.exe` | **Desktop Daemon & Overlay Host** | Long-lived single instance (enforced via Windows Named Mutex). Lives in the system tray, owns human config, renders stacked `gpui` cards, and listens on a local Windows Named Pipe. |
| `clink.exe mcp` | **MCP Stdio Server** | Short-lived child process spawned by an MCP host (T3 Code, Claude Code, etc.). Connects to the daemon over the Named Pipe, auto-launching `clink.exe` if it is not running. |

### Why stdio proxy + daemon instead of HTTP MCP?
1. **Accurate origin detection for View & Focus-Skip:** Because the AI host spawns `clink.exe mcp`, clink can walk the Windows parent process tree (`CreateToolhelp32Snapshot`) to locate the originating GUI window (`HWND`), such as T3 Code or Windows Terminal.
2. **Zero manual startup:** Any MCP client starts `clink.exe mcp`, which ensures the daemon is running automatically.
3. **Universal MCP compatibility:** Stdio transport works across all MCP clients with no port management.

---

## 3. MCP Contract

The MCP server uses the official Rust SDK (`rmcp`) over `stdio`. All diagnostic logging goes strictly to `stderr` so `stdout` remains clean for JSON-RPC frames.

**No configuration tools are exposed via MCP.**

### Tools

#### `ask`
Blocks until the user submits an answer, clicks **View**, clicks **Close (✕)**, or clink skips/rejects the request.

**Inputs:**
- `question` (`string`, required unless `question_id` is given): The question or prompt to display.
- `question_id` (`string`, optional): Keep waiting for a question that returned `pending`. Nothing else is needed with it.
- `options` (`array<{ id: string, label: string, description?: string }>`, optional, at most 20): Selectable choices. Ids must be unique and labels non-empty; otherwise the call fails with an error the model can fix.
- `allow_free_text` (`boolean`, optional, default `true` when `options` is empty, `false` otherwise): Whether to show a text input alongside options.
- `context` (`string`, optional): Brief secondary detail (e.g., file or command context).
- `source_label` (`string`, optional): Human-readable label for the calling session/project (falls back to detected parent app / working directory).

**Outputs (structured JSON):**
- Answered:
  ```json
  { "status": "answered", "selected_option": "A", "text": "optional custom text" }
  ```
- Deferred by user (**View** or **Close (✕)**):
  ```json
  { "status": "deferred", "reason": "view" }
  ```
  or
  ```json
  { "status": "deferred", "reason": "dismissed" }
  ```
- Disabled by user config:
  ```json
  { "status": "disabled" }
  ```
- Skipped because the originating app is already in the foreground, or because the user paused clink:
  ```json
  { "status": "skipped", "reason": "origin_focused" }
  ```
  or `"reason": "paused"`.
- Still waiting when the client's time limit is near (see [Short client time limits](#short-client-time-limits)); the card stays open:
  ```json
  { "status": "pending", "question_id": "…" }
  ```
- `question_id` no longer known (answered elsewhere, closed, or kept unanswered for more than 5 minutes after `pending`):
  ```json
  { "status": "expired" }
  ```

#### `notify_done`
Non-blocking notification that an agent has finished its task.

**Inputs:**
- `summary` (`string`, required): Short completion summary.
- `source_label` (`string`, optional): Calling session/project label.

**Outputs:**
- `{ "status": "shown" }`
- `{ "status": "disabled" }`
- `{ "status": "skipped", "reason": "origin_focused" }` or `"reason": "paused"` (the notice is kept in **Recent**, marked as missed)

### Server Instructions for Models
The MCP server advertises instructions telling the client model:
- If `ask` returns `status: "deferred"`, `"disabled"`, `"skipped"` or `"expired"`, immediately fall back to the host's native user-input flow (e.g., `AskUserQuestion` in Claude Code or T3 Code's native prompt) without retrying `ask`.
- If `ask` returns `pending`, call `ask` again with only its `question_id`.
- If the client moves a pending `ask` to the background, wait for its result instead of guessing the answer or continuing with work that depends on it.

### Short client time limits
Some clients cancel tool calls after a fixed time (Codex: 60 seconds). `clink.exe mcp` learns the client's name from the MCP handshake; for known short-limit clients, or with `--max-wait <seconds>` / `CLINK_MAX_WAIT_SECS`, it sends the daemon a `wait_limit_ms`. When that runs out the daemon answers `pending`, keeps the card, and parks the question for 5 minutes; an `ask` with the `question_id` resumes waiting on the same card.

---

## 4. IPC Protocol (Windows Named Pipe)

- **Endpoint:** User-scoped Windows Named Pipe (`\\.\pipe\clink-mcp-<username>`; `CLINK_PIPE_NAME` overrides it for tests).
- **Framing:** Newline-delimited JSON (NDJSON) over full-duplex pipe connections.
- **Concurrency:** Multiple `clink.exe mcp` instances may connect simultaneously; each open `ask` request has a unique `request_id`.
- **Origin Metadata:** On connect/request, `clink.exe mcp` sends the detected originating process ID (`origin_pid`), top-level window handle (`origin_hwnd`, if resolved), executable name, working directory / project name, and the MCP client's name. After the MCP handshake it also sends `hello`, so the settings window can list connected agents.
- **Cancellation:** If a `clink.exe mcp` process disconnects or its MCP client cancels the `ask` call (e.g., user aborted the agent turn), the pipe closes and the daemon automatically removes any pending card belonging to that connection.
- **Keepalive:** While an `ask` is pending, `clink.exe mcp` sends MCP progress notifications to clients that request them, because some (such as Claude Code) abort tool calls that stay silent for too long.
- **Daemon lifetime:** An auto-launched daemon is detached from the MCP session: it does not inherit its stdio pipes, leaves its job object when allowed, and keeps running after the session ends.
- **Shutdown:** Quitting clink, or disabling notifications, answers every pending `ask` with `disabled` so waiting agents fall back to their native prompt.
- **Restart:** `clink.exe quit --restart` (used by the setup program during updates) answers waiting asks with `retry` instead. `clink.exe mcp` then reconnects for up to 90 seconds, starting the daemon itself after 20, and sends the same question again with the same `request_id`, so its card comes back. Lost connections are retried the same way.

---

## 5. Overlay Window & UX Behavior

### Card Interactions

| User Action | Result Sent to AI | Screen Behavior |
|---|---|---|
| Click an option button | `answered` with `selected_option` immediately on click | Card closes |
| Type text + press `Enter` or **Send** (`Shift+Enter` adds a line) | `answered` with `text` | Card closes |
| **Close (✕)** or `Esc` | `deferred` (`reason: "dismissed"`) | Card closes; user stays in current app/game |
| **View** | `deferred` (`reason: "view"`) | Card closes; originating app window is restored and brought to foreground |
| `1`–`9` (`Alt+1`–`9` while typing) | `answered` with that option | Card closes |
| `↑`/`↓`, `Tab`/`Shift+Tab`, then `Enter` or `Space` | `answered` with the highlighted option | Card closes |

When a card that has focus closes for any reason other than **View**, focus returns to the app the user was in before clicking it (unless that window has been minimized since).

### Stacking & Layout
- Multiple concurrent questions stack vertically in the user-configured screen corner (`top-right`, `top-left`, `bottom-right`, `bottom-left`), each showing its origin badge.
- The stack goes on the primary monitor, the monitor with the mouse, the monitor with the active window, or a specific display (`\\.\DISPLAYn`), and follows that monitor's DPI scale.
- Every card is its own window, sized to its measured content and shown only once that size is known. A card taller than the screen scrolls.
- Cards that do not fit on screen wait hidden, oldest first, and the last visible card shows how many are waiting (`+N more`).
- Completion notices (`notify_done`) appear in the same stack and auto-dismiss after the configured timeout. The countdown starts when the notice becomes visible and pauses while the pointer is over any card, so the stack never moves under the user's cursor, and while a game runs in exclusive fullscreen, so notices are still there afterwards.
- When no cards are active there are no overlay windows, so clink consumes zero clickable screen space.

### Focus & Fullscreen Strategy (Layered)
1. **No Focus Steal on Appear:** The `gpui` window obtains its Win32 `HWND` via `raw-window-handle`, sets `HWND_TOPMOST`, and shows using `SW_SHOWNOACTIVATE` / `SWP_NOACTIVATE` so borderless and DX11/DX12 Fullscreen-Optimized games are never minimized or interrupted. Clicking the card activates it normally for typing.
2. **Focus-Aware Skip:** Before showing any card, the daemon compares `GetForegroundWindow()` against `origin_hwnd` / `origin_pid`. If the user is already focused on the originating app, the card is skipped immediately. The desktop shell (`explorer.exe`) is never treated as an origin, even when it is the parent process of a terminal.
3. **Exclusive Fullscreen Fallback:** When `SHQueryUserNotificationState` reports `QUNS_RUNNING_D3D_FULL_SCREEN`, Windows bypasses the DWM compositor so no non-injected window can appear on top. clink plays a notification sound (if enabled) and keeps the `ask` card queued in the background so it is immediately visible if the user Alt+Tabs.
4. **UIAccess Band (opt-in):** `scripts/install-from-source.ps1 -UiAccess` installs clink under `C:\Program Files\clink-mcp\` with a second file, `clink-overlay.exe`: a copy of `clink.exe` whose manifest says `uiAccess="true"`, signed with a certificate generated and trusted on that computer. Its overlays sit legitimately above the taskbar and other topmost windows. `clink.exe` itself cannot request UIAccess, because Windows refuses to start such programs through `CreateProcess`, which is what MCP hosts use. Instead, when `clink.exe` starts as the daemon and finds that copy next to it, it hands the role over through the shell, and runs the daemon itself if Windows rejects the copy.

---

## 6. Human-Only Configuration

Stored locally at `%APPDATA%\clink-mcp\config.toml` (moved from `%APPDATA%\clink` on first start), edited in the settings window, from the tray menu, or directly by the user. Never readable or writable through MCP.

```toml
enabled = true
position = "top-right"      # "top-right" | "top-left" | "bottom-right" | "bottom-left"
monitor = "primary"         # "primary" | "cursor" | "active-window" | "\\.\DISPLAY2"
done_timeout_secs = 6       # 1 to 600
exclusive_fullscreen_sound = true
check_for_updates = true
```

Manual edits are picked up within a couple of seconds, without restarting clink. Each setting is read on its own: a bad value keeps that setting's last good value instead of resetting the others, and the problem is reported in the tray and the settings window. If the file is not valid TOML at all, clink starts from `config.backup.toml`, the last file it wrote successfully, and refuses to overwrite the broken file.

Not stored in the file: **Start with Windows** (the current user's `Run` registry key, so it always matches Task Manager) and **Pause** (15 minutes, 1 hour or until 8:00 tomorrow; it ends when clink restarts).

The settings window (left click on the tray icon, or running `clink.exe` again) has General, Appearance, Notifications, Integrations and About sections, with test cards, recent notices, copyable setup for each AI app, connected agents and updates. The tray icon shows the number of open questions, or an amber badge while paused; its menu has the frequent actions.

---

## 7. Crate Module Layout

```text
src/
├── main.rs              # CLI entry point
├── lib.rs               # Library root exposing modules for tests
├── app.rs               # Product name, identifiers, version
├── cli.rs               # Command-line parsing
├── config.rs            # Human-only config model, lenient reading, backup & migration
├── protocol.rs          # IPC request/response & MCP domain types
├── mcp/
│   └── mod.rs           # Stdio MCP server (`rmcp`), time limits, reconnects
├── daemon/
│   ├── mod.rs           # Single-instance daemon & request handling
│   ├── state.rs         # Pause, recent notices, sessions, update status
│   └── update.rs        # Update checks and verified installs (WinHTTP, SHA-256, minisign)
├── ipc/
│   └── mod.rs           # Named Pipe client/server & daemon auto-launch
├── ui/
│   ├── mod.rs           # `gpui` overlay host: card windows, stacking, monitors
│   ├── card.rs          # Card rendering, measurement & keyboard
│   ├── settings.rs      # Settings window
│   ├── widgets.rs       # Shared controls
│   └── text_field.rs    # Text input: selection, clipboard, dead keys & IME
└── platform/
    ├── mod.rs           # OS abstraction traits/stubs
    ├── autostart.rs     # "Start with Windows" registry entry
    ├── tray.rs          # Tray icon, badges, notifications & menu
    └── windows.rs       # Win32 topmost/no-activate, origin detection, monitors, focus & fullscreen checks

examples/release.rs      # Release signing (minisign keygen/sign/verify)
install.ps1              # URL installer: verifies and runs a release's setup program
packaging/clink.nsi      # Per-user setup program (NSIS)
scripts/package.ps1      # Builds the setup program, zip and checksums
scripts/install-from-source.ps1  # Installs your own build, optionally with UIAccess
```

---

## 8. Releases & Updates

- Tags `vX.Y.Z` matching `Cargo.toml` trigger `.github/workflows/release.yml`: tests, release build, optional Authenticode signing, `scripts/package.ps1`, minisign signature of `SHA256SUMS.txt`, build provenance attestation and the GitHub release, whose notes come from `CHANGELOG.md`.
- Assets: `clink-mcp-vX.Y.Z-setup.exe`, `clink-mcp-vX.Y.Z-windows-x64.zip`, `clink-mcp-vX.Y.Z-install.ps1`, `install.ps1`, `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig`.
- The setup program installs per user to `%LOCALAPPDATA%\Programs\clink-mcp` (uninstall key `HKCU\…\Uninstall\clink-mcp`). When updating it runs `clink.exe quit --restart`, renames a `clink.exe` that agent sessions still run to `clink.exe.<n>.old` (deleted later), installs and starts the new version. The uninstaller deletes only the files it installed.
- The daemon checks `releases/latest` once a day when allowed. Installing downloads the setup program, checks the minisign signature (builds embed `keys/minisign.pub`) and the SHA-256 checksum, and runs it with `/S /UPDATE`. Only stable versions newer than the running one are offered.
