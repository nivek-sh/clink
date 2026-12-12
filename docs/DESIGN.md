# clink — Architecture & Design

This document captures the architectural decisions and roadmap for **clink**, a Windows-first desktop overlay and MCP server built in Rust.

## 1. Goals & Non-Goals

### Goals
- Surface AI agent questions and completion notices as always-on-top floating cards without interrupting the user's current activity (e.g., borderless fullscreen games, videos, browsing).
- Let the user answer questions (free text, multiple choice, or both) directly from the overlay, defer to the originating app via **View**, or dismiss via **Close (✕)**.
- Keep configuration strictly human-owned and never modifiable by AI models through MCP.
- Ship as a single native Windows executable (`clink.exe`) written entirely in Rust (`gpui` + `rmcp`).

### Non-Goals (v1)
- DLL injection or graphics-API hooking into exclusive-fullscreen games (unsafe with anti-cheat systems such as Vanguard, EAC, and BattlEye).
- Privilege-escalation hacks (such as stealing tokens from `winlogon.exe`) to force z-order bands.
- Focusing a specific terminal tab or deep-linking into a specific thread when pressing **View** (bringing the originating application window to the foreground is sufficient for v1).
- Cross-platform Linux/macOS UI in v1 (architecture keeps platform code isolated under `platform::windows` so other OSes can be added later).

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
- `question` (`string`, required): The question or prompt to display.
- `options` (`array<{ id: string, label: string, description?: string }>`, optional): Selectable choices.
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
- Skipped because the originating app is already in the foreground:
  ```json
  { "status": "skipped", "reason": "origin_focused" }
  ```

#### `notify_done`
Non-blocking notification that an agent has finished its task.

**Inputs:**
- `summary` (`string`, required): Short completion summary.
- `source_label` (`string`, optional): Calling session/project label.

**Outputs:**
- `{ "status": "shown" }`
- `{ "status": "disabled" }`
- `{ "status": "skipped", "reason": "origin_focused" }`

### Server Instructions for Models
The MCP server advertises instructions telling the client model:
- If `ask` returns `status: "deferred"`, `status: "disabled"`, or `status: "skipped"`, immediately fall back to the host's native user-input flow (e.g., `AskUserQuestion` in Claude Code or T3 Code's native prompt) without retrying `ask`.
- If the client moves a pending `ask` to the background, wait for its result instead of guessing the answer or continuing with work that depends on it.

---

## 4. IPC Protocol (Windows Named Pipe)

- **Endpoint:** User-scoped Windows Named Pipe (`\\.\pipe\clink-<username-or-sid>`).
- **Framing:** Newline-delimited JSON (NDJSON) over full-duplex pipe connections.
- **Concurrency:** Multiple `clink.exe mcp` instances may connect simultaneously; each open `ask` request has a unique `request_id`.
- **Origin Metadata:** On connect/request, `clink.exe mcp` sends the detected originating process ID (`origin_pid`), top-level window handle (`origin_hwnd`, if resolved), executable name, and working directory / project name.
- **Cancellation:** If a `clink.exe mcp` process disconnects or its MCP client cancels the `ask` call (e.g., user aborted the agent turn), the pipe closes and the daemon automatically removes any pending card belonging to that connection.
- **Keepalive:** While an `ask` is pending, `clink.exe mcp` sends MCP progress notifications to clients that request them, because some (such as Claude Code) abort tool calls that stay silent for too long.
- **Daemon lifetime:** An auto-launched daemon is detached from the MCP session: it does not inherit its stdio pipes, leaves its job object when allowed, and keeps running after the session ends.
- **Shutdown:** Quitting clink, or disabling notifications, answers every pending `ask` with `disabled` so waiting agents fall back to their native prompt.

---

## 5. Overlay Window & UX Behavior

### Card Interactions

| User Action | Result Sent to AI | Screen Behavior |
|---|---|---|
| Click an option button | `answered` with `selected_option` immediately on click | Card closes |
| Type text + press `Enter` or **Send** (`Shift+Enter` adds a line) | `answered` with `text` | Card closes |
| **Close (✕)** or `Esc` | `deferred` (`reason: "dismissed"`) | Card closes; user stays in current app/game |
| **View** | `deferred` (`reason: "view"`) | Card closes; originating app window is restored and brought to foreground |

When a card that has focus closes for any reason other than **View**, focus returns to the app the user was in before clicking it (unless that window has been minimized since).

### Stacking & Layout
- Multiple concurrent questions stack vertically in the user-configured screen corner (`top-right`, `top-left`, `bottom-right`, `bottom-left`), each showing its origin badge.
- Every card is its own window, sized to its measured content and shown only once that size is known. A card taller than the screen scrolls.
- Cards that do not fit on screen wait hidden, oldest first, and the last visible card shows how many are waiting (`+N more`).
- Completion notices (`notify_done`) appear in the same stack and auto-dismiss after the configured timeout. The countdown starts when the notice becomes visible and pauses while the pointer is over any card, so the stack never moves under the user's cursor.
- When no cards are active there are no overlay windows, so clink consumes zero clickable screen space.

### Focus & Fullscreen Strategy (Layered)
1. **No Focus Steal on Appear:** The `gpui` window obtains its Win32 `HWND` via `raw-window-handle`, sets `HWND_TOPMOST`, and shows using `SW_SHOWNOACTIVATE` / `SWP_NOACTIVATE` so borderless and DX11/DX12 Fullscreen-Optimized games are never minimized or interrupted. Clicking the card activates it normally for typing.
2. **Focus-Aware Skip:** Before showing any card, the daemon compares `GetForegroundWindow()` against `origin_hwnd` / `origin_pid`. If the user is already focused on the originating app, the card is skipped immediately. The desktop shell (`explorer.exe`) is never treated as an origin, even when it is the parent process of a terminal.
3. **Exclusive Fullscreen Fallback:** When `SHQueryUserNotificationState` reports `QUNS_RUNNING_D3D_FULL_SCREEN`, Windows bypasses the DWM compositor so no non-injected window can appear on top. clink plays a notification sound (if enabled) and keeps the `ask` card queued in the background so it is immediately visible if the user Alt+Tabs.
4. **UIAccess Band (opt-in):** `install.ps1 -UiAccess` installs clink under `C:\Program Files\clink\` with a second file, `clink-overlay.exe`: a copy of `clink.exe` whose manifest says `uiAccess="true"`, signed with a certificate generated and trusted on that computer. Its overlays sit legitimately above the taskbar and other topmost windows. `clink.exe` itself cannot request UIAccess, because Windows refuses to start such programs through `CreateProcess`, which is what MCP hosts use. Instead, when `clink.exe` starts as the daemon and finds that copy next to it, it hands the role over through the shell, and runs the daemon itself if Windows rejects the copy.

---

## 6. Human-Only Configuration

Stored locally at `%APPDATA%\clink\config.toml`, edited via the system tray menu or directly by the user. Never readable or writable through MCP.

```toml
enabled = true
position = "top-right" # "top-right" | "top-left" | "bottom-right" | "bottom-left"
done_timeout_secs = 6
exclusive_fullscreen_sound = true
```

Manual edits are picked up within a couple of seconds, without restarting clink. If the file is not valid TOML, clink keeps the last valid settings and the tray refuses to overwrite it.

System tray menu actions (the icon turns gray while notifications are disabled):
- Enable notifications (toggle)
- Position submenu (`Top Right`, `Top Left`, `Bottom Right`, `Bottom Left`)
- Start with Windows (toggle). Stored only in the current user's `Run` registry key, so it always matches what Task Manager shows.
- Open config file
- Quit clink

---

## 7. Crate Module Layout

```text
src/
├── main.rs              # CLI entry point (daemon vs `mcp` subcommand)
├── lib.rs               # Library root exposing modules for tests
├── cli.rs               # Command-line mode parsing
├── config.rs            # Human-only config model & defaults
├── protocol.rs          # IPC request/response & MCP domain types
├── mcp/
│   └── mod.rs           # Stdio MCP server (`rmcp`)
├── daemon/
│   └── mod.rs           # Single-instance daemon & request handling
├── ipc/
│   └── mod.rs           # Named Pipe client/server & daemon auto-launch
├── ui/
│   ├── mod.rs           # `gpui` overlay host: card windows & stacking
│   ├── card.rs          # Card rendering & measurement
│   └── text_field.rs    # Text input: selection, clipboard, dead keys & IME
└── platform/
    ├── mod.rs           # OS abstraction traits/stubs
    ├── autostart.rs     # "Start with Windows" registry entry
    ├── tray.rs          # System tray icon & human-only settings menu
    └── windows.rs       # Win32 HWND topmost/no-activate, origin detection, focus & fullscreen checks

assets/clink.ico         # Executable icon, embedded by build.rs
scripts/install.ps1      # Per-user or UIAccess installation, update & removal
```

---

## 8. Implementation Phases

- **Phase 0:** Design documentation (`docs/DESIGN.md`), updated `README.md`, and modular Cargo crate skeleton.
- **Phase 1:** Windows technical spike validating `gpui` + `HWND` topmost/no-activate + text input, `#![windows_subsystem = "windows"]` with stdio MCP pipes, and Win32 parent-window / foreground / exclusive-fullscreen detection.
- **Phase 2:** Windows Named Pipe IPC protocol and `clink.exe mcp` (`rmcp`) with integration tests.
- **Phase 3:** Single-instance daemon, system tray icon, `%APPDATA%\clink\config.toml`, focus-skip, and **View** window focusing.
- **Phase 4:** Stacked `gpui` cards (`ask` + auto-dismissing `notify_done`) and exclusive-fullscreen sound fallback.
- **Phase 5:** Optional `uiAccess="true"` manifest, self-signed install script for `Program Files`, autostart option, and setup docs for T3 Code and Claude Code.
