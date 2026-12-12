# clink

> Always-on-top interactive notifications for when your AI agent needs you.

**clink** is a single-binary Windows desktop app and [MCP](https://modelcontextprotocol.io) server built in Rust (`gpui` + `rmcp`). When an AI agent (T3 Code, Claude Code, or any MCP-compatible client) needs input from you, clink shows a floating card *on top of everything* — without stealing focus from borderless fullscreen games or videos — so you can answer without switching context.

It was originally designed for [T3 Code](https://github.com/pingdotgg/t3code), but any model or MCP client can use it.

## The problem

You leave an AI agent working and start playing a game, watching a video, or simply get distracted. The agent stops to ask you something… and sits there waiting for minutes (or hours) without you noticing. Sound notifications are easy to miss or ignore, and switching windows to answer interrupts whatever you were doing.

## How it works

- **Instant questions (`ask`):** when the agent needs a decision, a card appears in your chosen corner of the screen with:
  - a free-form question (text input),
  - options to choose from (e.g. `A`, `B`, `C`), and/or
  - both: options plus a custom answer.
- **Stays visible until you act:** a question card never auto-dismisses. You can:
  1. **Answer** directly via text and/or an option,
  2. **Close (`✕`)** to dismiss the card and stay in what you were doing (the agent falls back to its native prompt), or
  3. **View** to dismiss the card and bring the originating app (T3 Code, terminal, etc.) to the foreground so you can answer *in place*.
- **Stacked cards:** multiple agents asking at the same time stack cleanly, each labeled with its origin.
- **No-disturb when already looking:** if the originating app is already in the foreground, clink skips the overlay and lets the app handle it natively.
- **Completion notice (`notify_done`):** notifies you when the agent finishes its work and auto-dismisses after a few seconds.
- **Exclusive fullscreen fallback:** plays a notification sound when Windows reports an exclusive fullscreen DirectX session that bypasses the desktop compositor.

## Installation

```powershell
git clone https://github.com/nivek-sh/clink
cd clink
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

Then connect your AI client, for example Claude Code:

```powershell
claude mcp add --scope user clink -- "$env:LOCALAPPDATA\Programs\clink\clink.exe" mcp
```

See [docs/SETUP.md](docs/SETUP.md) for T3 Code, Codex, starting with Windows, and staying above the taskbar.

## Architecture

clink ships as a single Windows executable (`clink.exe`) with two modes:

- `clink.exe` — resident system-tray app that owns your configuration and renders the overlay cards.
- `clink.exe mcp` — stdio MCP server configured in your AI client; connects to the running app over a local Windows Named Pipe (and starts it automatically if needed).

See [docs/DESIGN.md](docs/DESIGN.md) for the full architecture, MCP tool contract, IPC design, and implementation roadmap.

## Human-only configuration (not modifiable by the AI)

clink's configuration belongs strictly to the user and is **never exposed via MCP**. Change it from the system tray menu or by editing `%APPDATA%\clink\config.toml`:

- Enable/disable notifications, even while the MCP server stays active (the agent falls back to its app's normal flow).
- Notification corner: top-right, top-left, bottom-right, or bottom-left.
- Auto-dismiss timeout for completion notices.
- Exclusive-fullscreen fallback sound.
- Starting with Windows (tray menu only).

## Status

🚧 Early development — the MCP server, tray app, overlay cards and installer work end to end. There are no prebuilt releases yet.

## License

[MIT](LICENSE)
