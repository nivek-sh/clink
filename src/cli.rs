use std::time::Duration;

use crate::config::Corner;

/// Top-level execution mode for the single `clink` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the resident desktop daemon, system tray, and overlay host. Unless `background`, a
    /// daemon that is already running opens its settings window instead.
    Daemon { background: bool },
    /// Run the stdio MCP server spawned by an AI host (T3 Code, Claude Code, etc.).
    Mcp {
        /// Longest a single `ask` call waits before answering `pending`; detected when omitted.
        max_wait: Option<Duration>,
    },
    /// Ask the running daemon to exit. With `restart`, waiting agents keep their questions until
    /// a daemon is back (used by updates).
    Quit { restart: bool },
    /// Run a standalone interactive overlay demo card anchored to `corner`.
    Demo { corner: Corner },
    /// Print CLI usage information.
    Help,
    /// Print binary version.
    Version,
}

/// Parse command-line arguments (excluding argv[0]).
pub fn parse_args<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|a| a.as_ref().to_string()).collect();
    let Some((first, rest)) = args.split_first() else {
        return Ok(Command::Daemon { background: false });
    };
    let no_more = |rest: &[String], name: &str| match rest.first() {
        Some(extra) => Err(format!("unexpected argument '{extra}' for '{name}'")),
        None => Ok(()),
    };

    match first.as_str() {
        "--background" => {
            no_more(rest, "--background")?;
            Ok(Command::Daemon { background: true })
        }
        "settings" => {
            no_more(rest, "settings")?;
            Ok(Command::Daemon { background: false })
        }
        "mcp" => match rest {
            [] => Ok(Command::Mcp { max_wait: None }),
            [flag, seconds] if flag == "--max-wait" => {
                let seconds: u64 = seconds
                    .parse()
                    .ok()
                    .filter(|s| *s > 0)
                    .ok_or_else(|| format!("invalid --max-wait '{seconds}' (whole seconds)"))?;
                Ok(Command::Mcp {
                    max_wait: Some(Duration::from_secs(seconds)),
                })
            }
            [other, ..] => Err(format!("unexpected argument '{other}' for 'mcp'")),
        },
        "quit" => match rest {
            [] => Ok(Command::Quit { restart: false }),
            [flag] if flag == "--restart" => Ok(Command::Quit { restart: true }),
            [other, ..] => Err(format!("unexpected argument '{other}' for 'quit'")),
        },
        "demo" => {
            let corner = match rest.first() {
                Some(raw) => Corner::parse(raw).ok_or_else(|| {
                    format!(
                        "invalid corner '{raw}' (expected top-right, top-left, bottom-right, or bottom-left)"
                    )
                })?,
                None => Corner::TopRight,
            };
            no_more(rest.get(1..).unwrap_or_default(), "demo")?;
            Ok(Command::Demo { corner })
        }
        "-h" | "--help" | "help" => {
            no_more(rest, "help")?;
            Ok(Command::Help)
        }
        "-V" | "--version" => {
            no_more(rest, "--version")?;
            Ok(Command::Version)
        }
        other => Err(format!("unknown argument '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_daemon_with_no_args() {
        assert_eq!(
            parse_args(Vec::<&str>::new()),
            Ok(Command::Daemon { background: false })
        );
        assert_eq!(
            parse_args(["--background"]),
            Ok(Command::Daemon { background: true })
        );
        assert_eq!(
            parse_args(["settings"]),
            Ok(Command::Daemon { background: false })
        );
    }

    #[test]
    fn parses_mcp_subcommand() {
        assert_eq!(parse_args(["mcp"]), Ok(Command::Mcp { max_wait: None }));
        assert_eq!(
            parse_args(["mcp", "--max-wait", "50"]),
            Ok(Command::Mcp {
                max_wait: Some(Duration::from_secs(50))
            })
        );
        assert!(parse_args(["mcp", "--max-wait", "0"]).is_err());
        assert!(parse_args(["mcp", "--max-wait"]).is_err());
    }

    #[test]
    fn parses_quit() {
        assert_eq!(parse_args(["quit"]), Ok(Command::Quit { restart: false }));
        assert_eq!(
            parse_args(["quit", "--restart"]),
            Ok(Command::Quit { restart: true })
        );
    }

    #[test]
    fn parses_demo_subcommand_with_optional_corner() {
        assert_eq!(
            parse_args(["demo"]),
            Ok(Command::Demo {
                corner: Corner::TopRight
            })
        );
        assert_eq!(
            parse_args(["demo", "bottom-left"]),
            Ok(Command::Demo {
                corner: Corner::BottomLeft
            })
        );
        assert!(parse_args(["demo", "middle"]).is_err());
    }

    #[test]
    fn parses_help_and_version() {
        assert_eq!(parse_args(["--help"]), Ok(Command::Help));
        assert_eq!(parse_args(["-h"]), Ok(Command::Help));
        assert_eq!(parse_args(["--version"]), Ok(Command::Version));
    }

    #[test]
    fn rejects_unknown_or_extra_arguments() {
        assert!(parse_args(["bogus"]).is_err());
        assert!(parse_args(["mcp", "extra"]).is_err());
        assert!(parse_args(["quit", "now"]).is_err());
        assert!(parse_args(["demo", "top-left", "extra"]).is_err());
    }
}
