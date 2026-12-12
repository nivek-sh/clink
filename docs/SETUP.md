# Setup

## 1. Install clink

Requires Windows 10 or 11. Build it from source with a recent [Rust toolchain](https://rustup.rs) (MSVC) and the Windows SDK:

```powershell
git clone https://github.com/nivek-sh/clink
cd clink
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

clink is copied to `%LOCALAPPDATA%\Programs\clink`, gets a Start menu entry and starts in the system tray. No administrator rights are needed. Run the script again to update; open agent sessions keep working.

| Option | Effect |
|---|---|
| `-Autostart` | Start clink when you sign in. You can change it later from the tray menu (**Start with Windows**). Optional: agents start clink by themselves when they need it. |
| `-UiAccess` | Install under `Program Files` with a signed copy that can stay above the taskbar and other always-on-top windows. See [below](#staying-above-everything--uiaccess). |
| `-Uninstall` | Remove clink, keeping your settings in `%APPDATA%\clink`. You can also do it from **Settings → Apps**. |

## 2. Connect your AI client

Every client runs the same command, `clink.exe mcp`. The examples use the default install path; with `-UiAccess` it is `C:\Program Files\clink\clink.exe`.

### Claude Code

In PowerShell:

```powershell
claude mcp add --scope user clink -- "$env:LOCALAPPDATA\Programs\clink\clink.exe" mcp
```

To use clink without approving each call, allow its tools in `~/.claude/settings.json`:

```json
{
  "permissions": {
    "allow": ["mcp__clink__ask", "mcp__clink__notify_done"]
  }
}
```

Claude Code moves tool calls that take longer than two minutes to the background and gets the answer when you reply. clink tells the agent to wait for it, but if you prefer Claude Code to always block, set `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` to `0` (it applies to every MCP server).

### T3 Code

Add an MCP server named `clink` in T3 Code's settings:

- **Command:** `C:\Users\<you>\AppData\Local\Programs\clink\clink.exe`
- **Arguments:** `mcp`

Use the full path; `%LOCALAPPDATA%` may not be expanded. The server is available to new sessions. The time limits of the agent you use inside T3 Code still apply, so see the Codex section if you use it.

### Codex

Codex cancels tool calls after 60 seconds by default, which is too short for a question that waits for you. Raise the limit in `~/.codex/config.toml`:

```toml
[mcp_servers.clink]
command = 'C:\Users\<you>\AppData\Local\Programs\clink\clink.exe'
args = ["mcp"]
tool_timeout_sec = 86400
```

### Other clients

Any client that supports stdio MCP servers works. If it limits how long a tool call may take, raise that limit: `ask` waits until you respond. When a client gives up on a call, clink removes the card.

## 3. Tell your agent when to use it

clink describes itself to the agent, but a line in your global instructions (`~/.claude/CLAUDE.md`, `AGENTS.md`...) makes its use more consistent:

```markdown
When you need a decision or an answer from me, ask through clink's `ask` tool. If it returns
`deferred`, `disabled` or `skipped`, ask me here instead. When you finish a long task, call `notify_done`.
```

To check that everything works, ask your agent to "ask me something with clink" and switch to another window right away. clink stays quiet while you are already looking at the agent's app.

## Staying above everything (`-UiAccess`)

Regular always-on-top windows can still be covered by the taskbar or by other always-on-top windows. Windows lets accessibility tools go above them through a privilege called UIAccess, but only if they are signed with a trusted certificate and installed in a protected folder.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -UiAccess
```

After you approve the administrator prompt, the script:

1. copies clink to `C:\Program Files\clink`,
2. creates `clink-overlay.exe`, a copy of `clink.exe` that requests UIAccess,
3. creates a code-signing certificate, **adds it to this computer's trusted root certificates** and signs the copy,
4. deletes the certificate's private key, so nothing else can ever be signed with it.

`-Uninstall` removes the certificate too. You do not need any of this for borderless games: the regular installation already shows up over them.

No option makes cards appear over *exclusive* fullscreen games. clink plays a sound instead, and the card is waiting when you leave the game.
