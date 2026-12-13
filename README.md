<p align="center">
  <img src="assets/clink.png" width="96" height="96" alt="">
</p>

<h1 align="center">clink MCP</h1>

<p align="center">
  <strong>Answer your AI agent without switching apps.</strong><br>
  Interactive cards for Windows 10 and 11 · x64
</p>

<p align="center">
  <a href="https://github.com/nivek-sh/clink/releases/latest"><img alt="Download the latest release for Windows" src="https://img.shields.io/github/v/release/nivek-sh/clink?label=Download%20for%20Windows&amp;color=155EEF&amp;style=flat-square"></a>
  <a href="https://github.com/nivek-sh/clink/actions/workflows/ci.yml"><img alt="Windows CI" src="https://img.shields.io/github/actions/workflow/status/nivek-sh/clink/ci.yml?branch=master&amp;label=Windows%20CI&amp;style=flat-square"></a>
</p>

When your agent needs a decision, clink shows the question over your game, video, or desktop. The card appears without taking focus. Pick an option or type a reply, and the agent can keep working. A brief **Done** card lets you know when it finishes.

<p align="center">
  <img src="docs/images/demo.gif" width="616" alt="A card asks which database to use. A reply is followed by a completion notice.">
</p>

## Get started

### 1. Install clink

[Download the latest release](https://github.com/nivek-sh/clink/releases/latest) and run the file ending in **`-setup.exe`**. It installs for your Windows account without administrator rights. For a portable copy, extract the **`-windows-x64.zip`** file and run `clink.exe`.

<details>
<summary>Install from PowerShell or choose a specific version</summary>

Install the latest release with this command.

```powershell
irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1 | iex
```

To install a specific version, use its release tag.

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1))) -Version v1.0.0
```

The [install script](install.ps1) verifies the signed checksums and the setup program's SHA-256 hash before launching it. See [installation options](docs/SETUP.md#1-install-clink-mcp) for startup, custom folders, and removal.

</details>

### 2. Connect your agent

Click the clink icon in the system tray and open **Integrations**. Copy the settings for your client, then start a new session in that client.

| Client | Where to use the copied settings |
| --- | --- |
| [T3 Code](docs/SETUP.md#t3-code) | In settings, add an MCP server named `clink`. Paste the executable path as the command and add `mcp` as the argument. |
| [Claude Code](docs/SETUP.md#claude-code) | Run the copied `claude mcp add` command in PowerShell. |
| [Codex](docs/SETUP.md#codex) | Add the copied block to `~/.codex/config.toml`. |
| [Other MCP clients](docs/SETUP.md#other-apps) | Choose stdio transport and run `clink.exe` with the argument `mcp`. |

### 3. Try a question

Open **General → Test question** to try a card locally. To test the full connection, send this prompt to your agent and switch to another window.

> Use clink to ask which database I prefer. Offer PostgreSQL and SQLite. After I answer, use clink to notify me of my choice.

**Still looking at the agent's window?** clink skips the overlay when that window is in front. If the card never appears, check **Integrations → Connected agents** and the [troubleshooting guide](docs/SETUP.md#troubleshooting).

## Answer a card

| Action | What happens |
| --- | --- |
| Click an option or send a reply | The card closes and the agent receives your answer. |
| Click **View** | clink brings the originating app forward and asks the agent to repeat the question there. |
| Click **×** or press `Esc` | clink asks the agent to repeat the question in its own app without bringing it forward. |

Once the card has focus, use `Tab` to move between choices and the text box. Press `1`–`9` to pick an option, or `Alt` + a number while typing. Use `Enter` to submit and `Shift` + `Enter` for a new line.

## Choose when and where cards appear

- **Placement.** Pick a corner and a monitor, or follow the pointer or active window. Questions from multiple agents stack, and the tray icon counts pending answers.
- **Quiet time.** Pause cards for 15 minutes, an hour, or until tomorrow. Agents ask in their own apps while paused. Right-click the tray icon and open **Recent notices** to catch up on completed tasks.
- **Games.** Cards work over windowed and borderless games. In exclusive fullscreen, cards stay hidden until you switch back. You can enable a sound for this case. The taskbar and other always-on-top windows can also [cover cards](docs/SETUP.md#staying-above-everything--uiaccess).

<details>
<summary>See the settings window</summary>

![General settings with controls for startup, notification pauses, and test cards](docs/images/settings.png)

</details>

## How it works

clink exposes two [Model Context Protocol](https://modelcontextprotocol.io) tools. The agent calls `ask` for a decision and `notify_done` for a completion notice. For clients with a time limit, `ask` can return `pending` while the card stays open. The agent calls `ask` again with the same `question_id` to wait for your reply.

You can [add instructions for your agent](docs/SETUP.md#3-tell-your-agent-when-to-use-it) to tell it when to use each tool.

Your client launches `clink.exe mcp`, which starts the tray app if needed. The two processes exchange questions and answers over a local Windows named pipe. Replies go back to your agent through its client. Neither MCP tool can read or change your clink settings.

The tray app keeps the last 15 completion notices in memory. Settings live in `%APPDATA%\clink-mcp\config.toml`. In **About**, you can turn off daily GitHub update checks or click **Install** to [apply a verified update](docs/SETUP.md#updating).

## Build from source

Use the Rust MSVC toolchain and the Windows SDK. Packaging also requires [NSIS](https://nsis.sourceforge.io/).

```powershell
cargo build --release --locked
cargo test --all-targets --locked
.\scripts\package.ps1 -NoBuild
```

The executable is in `target\release` and the installer, portable archive, and checksums are in `dist`.

[Setup guide](docs/SETUP.md) · [Architecture and MCP tools](docs/DESIGN.md) · [Changelog](CHANGELOG.md) · [MIT license](LICENSE)

clink MCP is independent of [Clink for cmd.exe](https://github.com/chrisant996/clink).
