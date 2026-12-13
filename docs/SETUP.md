# Setup

## 1. Install clink MCP

Requires 64-bit Windows 10 or 11. Pick one:

- **Setup program.** Download `clink-mcp-<version>-setup.exe` from the [latest release](https://github.com/nivek-sh/clink/releases/latest) and run it. On the last page you can start clink with Windows.
- **PowerShell**, newest release:

  ```powershell
  irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1 | iex
  ```

  or a specific one, with options:

  ```powershell
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1))) -Version v1.0.0 -Autostart
  ```

- **Portable.** Unzip `clink-mcp-<version>-windows-x64.zip` anywhere and run `clink.exe`. To update, replace the file: **Install** in clink would install the regular version instead.

Both installers put clink in `%LOCALAPPDATA%\Programs\clink-mcp` without administrator rights, add it to the Start menu and to **Settings → Apps**, and start it in the system tray. The first time, the settings window opens to help you connect your AI apps.

| `install.ps1` option | Effect |
|---|---|
| `-Version v1.2.3` | Install that release instead of the newest one. |
| `-Autostart` | Start clink when you sign in. Otherwise your earlier choice is kept. You can change it in clink's settings at any time. |
| `-NoLaunch` | Do not start clink after installing. |
| `-InstallDir <folder>` | Install somewhere else. |
| `-Uninstall` | Remove clink. |
| `-SourceDir <folder>` | Install from downloaded release files instead of GitHub. |

Before anything runs, `install.ps1` checks that `SHA256SUMS.txt` is signed with the clink MCP release key ([keys/](../keys/README.md)) and that the setup program matches its checksum.

### Updating

clink checks GitHub for a new release once a day (you can turn that off in **About**). When there is one, the tray icon tells you and **Install** in the tray menu or in **About** updates it after the same checks. Questions that agents are waiting on survive the update: their cards come back once the new version starts. Running the setup program or `install.ps1` again does the same.

### Uninstalling

Use **Settings → Apps → clink MCP**, or `install.ps1 -Uninstall`. Only the files clink installed are deleted. Your settings in `%APPDATA%\clink-mcp` are kept; delete that folder to remove them too. Remember to remove clink from your AI apps as well.

### Coming from clink 0.1.0

0.1.0 was installed by a script to `%LOCALAPPDATA%\Programs\clink`. The setup program closes and removes it, keeps starting with Windows if it did, and clink moves your settings from `%APPDATA%\clink` on first start. Update the path in your AI apps to the new one: `%LOCALAPPDATA%\Programs\clink-mcp\clink.exe`.

## 2. Connect your AI app

Every app runs the same command, `clink.exe mcp`. Open clink from the tray and go to **Integrations**: it shows each snippet below with the real path filled in, ready to copy, and lists the agents that are connected.

### Claude Code

```powershell
claude mcp add --scope user clink -- "$env:LOCALAPPDATA\Programs\clink-mcp\clink.exe" mcp
```

To use clink without approving each call, allow its tools in `~/.claude/settings.json`:

```json
{
  "permissions": {
    "allow": ["mcp__clink__ask", "mcp__clink__notify_done"]
  }
}
```

Claude Code moves tool calls that take longer than two minutes to the background and gets the answer when you reply. clink tells the agent to wait for it.

### T3 Code

Add an MCP server named `clink` in T3 Code's settings:

- **Command:** `C:\Users\<you>\AppData\Local\Programs\clink-mcp\clink.exe`
- **Arguments:** `mcp`

Use the full path; `%LOCALAPPDATA%` may not be expanded. New sessions get the server.

### Codex

Add to `~/.codex/config.toml`:

```toml
[mcp_servers.clink]
command = 'C:\Users\<you>\AppData\Local\Programs\clink-mcp\clink.exe'
args = ["mcp"]
```

Codex cancels tool calls after 60 seconds. clink knows this: after 50 seconds it returns `pending` with a `question_id`, leaves the card open, and the agent calls `ask` again with that id to keep waiting. Nothing to configure.

### Other apps

Any app that supports stdio MCP servers works. If it cancels tool calls after a fixed time, start clink with a shorter wait so that it hands back `pending` in time:

```text
clink.exe mcp --max-wait 50
```

(`CLINK_MAX_WAIT_SECS=50` in the environment does the same.)

## 3. Tell your agent when to use it

clink describes itself to the agent, but a line in your global instructions (`~/.claude/CLAUDE.md`, `AGENTS.md`...) makes its use more consistent. **Integrations** has a copy button for it:

```markdown
When you need a decision or an answer from me, ask through clink's `ask` tool. If it returns
`deferred`, `disabled`, `skipped` or `expired`, ask me here instead. If it returns `pending`,
call `ask` again with its `question_id`. When you finish a long task, call `notify_done`.
```

To check that everything works, click **Test question** in **General**, or ask your agent to "ask me something with clink" and switch to another window right away. clink stays quiet while you are already looking at the agent's app.

## Troubleshooting

- **No cards appear.** Check that **Show cards** is on and that clink is not paused (the tray icon shows an amber badge while paused). Agents fall back to asking in their own app in both cases.
- **The agent says clink is not connected.** Check the path in your AI app, then look at **Integrations → Connected agents**: every agent that started `clink.exe mcp` since clink started is listed there.
- **Something in `config.toml` is wrong.** clink keeps the last good value of each setting, shows what it could not read in the tray and in the settings window, and keeps a copy of the last good file in `config.backup.toml`.
- **clink is not running.** Agents start it when they need it. Run `clink.exe` (or use the Start menu) to start it yourself.

## Staying above everything (`-UiAccess`)

Regular always-on-top windows can still be covered by the taskbar or by other always-on-top windows. Windows lets accessibility tools go above them through a privilege called UIAccess, but only if they are signed with a trusted certificate and installed in a protected folder. Releases do not include that, but you can set it up with your own build:

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install-from-source.ps1 -UiAccess
```

After you approve the administrator prompt, the script:

1. copies clink to `C:\Program Files\clink-mcp`,
2. creates `clink-overlay.exe`, a copy of `clink.exe` that requests UIAccess,
3. creates a code-signing certificate, **adds it to this computer's trusted root certificates** and signs the copy,
4. deletes the certificate's private key, so nothing else can ever be signed with it.

`-Uninstall` removes the certificate too. Uninstall a regular installation first. You do not need any of this for borderless games: the regular installation already shows up over them.

No option makes cards appear over *exclusive* fullscreen games. clink beeps instead, and the card is waiting when you leave the game.
