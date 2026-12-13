# clink MCP

> Always-on-top cards for when your AI agent needs you.

[![Download for Windows](https://img.shields.io/github/v/release/nivek-sh/clink?label=Download%20for%20Windows&logo=windows&style=for-the-badge&color=3B82F6)](https://github.com/nivek-sh/clink/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/nivek-sh/clink/ci.yml?branch=master&label=CI&style=for-the-badge)](https://github.com/nivek-sh/clink/actions/workflows/ci.yml)

You leave an agent working and go play a game or watch something. The agent stops to ask you a question… and waits for an hour without you noticing. **clink MCP** shows that question as a small card on top of everything, without stealing focus, so you answer it in a second and carry on.

![A question card appears over a game, is answered from the keyboard, and a done notice follows](docs/images/demo.gif)

It works with any [MCP](https://modelcontextprotocol.io) client: [T3 Code](https://github.com/pingdotgg/t3code), Claude Code, Codex and others.

## Install

**[Download the setup program](https://github.com/nivek-sh/clink/releases/latest)** (`clink-mcp-<version>-setup.exe`) and run it. It installs for your account only and needs no administrator rights.

Or install from PowerShell:

```powershell
irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1 | iex
```

A specific version:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/nivek-sh/clink/master/install.ps1))) -Version v1.0.0
```

The script checks the release's signature and checksum before it runs anything. It also takes `-Autostart`, `-NoLaunch`, `-InstallDir <folder>` and `-Uninstall`. Each release also has a portable zip.

Then open clink from the tray and go to **Integrations**: it shows the exact command or settings for your AI app, ready to copy. See [docs/SETUP.md](docs/SETUP.md) for details.

## What it does

<img src="docs/images/card-question.png" alt="A question card with three options and a text box" width="380" align="right">

- **Questions (`ask`).** A card with the agent's question, options to pick and/or a text box. It stays until you act: answer, **✕** to answer in the agent's app instead, or **View** to jump to that app.
- **Keyboard first.** Press `1`–`9` to pick an option, arrows or `Tab` to move, `Enter` to answer, `Esc` to close.
- **Done notices (`notify_done`).** A short card when an agent finishes, which goes away by itself. The countdown waits while you play in exclusive fullscreen.
- **Never in the way.** Cards do not take focus from games or videos, stack when several agents ask at once, and stay away while you are already looking at the agent's app.
- **Do not disturb.** Pause for 15 minutes, an hour or until tomorrow; agents ask in their own app meanwhile, and notices go to **Recent**.
- **Survives restarts and short time limits.** Questions outlive clink updates and clients that cancel slow tool calls, like Codex after 60 seconds.
- **Updates itself** when you click **Install**, after checking the release's signature.

<br clear="right">

## Your settings stay yours

The AI cannot see or change clink's settings: they are not part of the MCP interface. Change them in the settings window (click the tray icon) or in `%APPDATA%\clink-mcp\config.toml`.

![The settings window](docs/images/settings.png)

- Show cards, or let agents ask in their own app.
- Corner and monitor: primary, the one with the mouse, the one with the active window, or a specific display.
- How long done notices stay, and a beep while a game runs in exclusive fullscreen.
- Start with Windows, automatic update checks.

## How it works

One program, `clink.exe`, in two roles:

- `clink.exe` runs in the system tray and shows the cards.
- `clink.exe mcp` is the MCP server your AI app starts. It talks to the tray app over a local named pipe and starts it when needed.

Everything stays on your computer. The only network request is the update check against GitHub, which you can turn off. See [docs/DESIGN.md](docs/DESIGN.md) for the design.

## Limits

- Windows 10 and 11 only.
- Cards cannot appear over games in *exclusive* fullscreen; clink beeps instead and the card waits for you. Borderless and windowed games are fine.
- Plain always-on-top windows can be covered by the taskbar. [Building it yourself with `-UiAccess`](docs/SETUP.md#staying-above-everything--uiaccess) removes that limit.

clink MCP is not related to [Clink](https://github.com/chrisant996/clink), the cmd.exe enhancement.

## Building

```powershell
cargo build --release      # target\release\clink.exe
cargo test
./scripts/package.ps1      # setup program, zip and checksums in dist\ (needs NSIS)
```

Changes are listed in [CHANGELOG.md](CHANGELOG.md). Versions follow [Semantic Versioning](https://semver.org).

## License

[MIT](LICENSE)
