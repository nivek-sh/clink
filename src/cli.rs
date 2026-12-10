/// Top-level execution mode for the single `clink` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the resident desktop daemon, system tray, and overlay host.
    Daemon,
    /// Run the stdio MCP server spawned by an AI host (T3 Code, Claude Code, etc.).
    Mcp,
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

    if iter.next().is_some() {
        return Err("unexpected extra arguments".to_string());
    }

    match first.as_ref() {
        "mcp" => Ok(Command::Mcp),
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        other => Err(format!("unknown argument '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, parse_args};

    #[test]
    fn defaults_to_daemon_with_no_args() {
        assert_eq!(parse_args(Vec::<&str>::new()), Ok(Command::Daemon));
    }

    #[test]
    fn parses_mcp_subcommand() {
        assert_eq!(parse_args(["mcp"]), Ok(Command::Mcp));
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
    }
}
