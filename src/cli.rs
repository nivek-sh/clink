use crate::config::Corner;

/// Top-level execution mode for the single `clink` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the resident desktop daemon, system tray, and overlay host.
    Daemon,
    /// Run the stdio MCP server spawned by an AI host (T3 Code, Claude Code, etc.).
    Mcp,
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
    let mut iter = args.into_iter();
    let Some(first) = iter.next() else {
        return Ok(Command::Daemon);
    };

    match first.as_ref() {
        "mcp" => {
            if iter.next().is_some() {
                return Err("unexpected extra arguments for 'mcp'".to_string());
            }
            Ok(Command::Mcp)
        }
        "demo" => {
            let corner = match iter.next() {
                Some(raw) => Corner::parse(raw.as_ref()).ok_or_else(|| {
                    format!(
                        "invalid corner '{}' (expected top-right, top-left, bottom-right, or bottom-left)",
                        raw.as_ref()
                    )
                })?,
                None => Corner::TopRight,
            };
            if iter.next().is_some() {
                return Err("unexpected extra arguments for 'demo'".to_string());
            }
            Ok(Command::Demo { corner })
        }
        "-h" | "--help" | "help" => {
            if iter.next().is_some() {
                return Err("unexpected extra arguments".to_string());
            }
            Ok(Command::Help)
        }
        "-V" | "--version" => {
            if iter.next().is_some() {
                return Err("unexpected extra arguments".to_string());
            }
            Ok(Command::Version)
        }
        other => Err(format!("unknown argument '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, parse_args};
    use crate::config::Corner;

    #[test]
    fn defaults_to_daemon_with_no_args() {
        assert_eq!(parse_args(Vec::<&str>::new()), Ok(Command::Daemon));
    }

    #[test]
    fn parses_mcp_subcommand() {
        assert_eq!(parse_args(["mcp"]), Ok(Command::Mcp));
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
        assert!(parse_args(["demo", "top-left", "extra"]).is_err());
    }
}
