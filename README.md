# clink

> Always-on-top interactive notifications for when your AI agent needs you.

**clink** is an [MCP](https://modelcontextprotocol.io) server paired with a small desktop app. When an AI agent (Claude Code, T3 Code, or any MCP-compatible client) needs input from you, clink shows a floating card *on top of everything* — even over fullscreen games or videos — so you can answer without switching context.

It was originally designed for [T3 Code](https://github.com/pingdotgg/t3code), but any model or MCP client can use it.

## The problem

You leave an AI agent working and start playing a game, watching a video, or simply get distracted. The agent stops to ask you something… and sits there waiting for minutes (or hours) without you noticing. Sound notifications are easy to miss or ignore, and switching windows to answer interrupts whatever you were doing.

## The idea

- **Instant questions:** when the agent needs a decision, a card appears in a corner of the screen with:
  - a free-form question (text input),
  - options to choose from (e.g. `A`, `B`, `C`), and/or
  - both: options plus a custom answer.
- **It doesn't close on its own:** the card stays visible until you:
  1. answer via text,
  2. pick an option, or
  3. press **View**, which takes you to the originating app (terminal, T3 Code, etc.) to answer *in place*; clink then closes and the question is shown in the original app as usual.
- **Completion notice:** the agent can also notify you when it has finished its work.
- **Everything is triggered by the AI** through the MCP tools.

## Human-only configuration (not modifiable by the AI)

clink's configuration belongs to the user and is **not exposed via MCP**:

- Notification position: top-right, top-left, bottom-right, or bottom-left.
- Enable/disable notifications, even while the MCP server stays active (in that case the agent falls back to its app's normal flow).

## Status

🚧 Early design. No working code yet.

## License

[MIT](LICENSE)
