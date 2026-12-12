#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;

use clink::cli::{Command, parse_args};

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Ok(Command::Daemon) => {
            if let Err(err) = clink::daemon::run() {
                eprintln!("clink daemon error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Ok(Command::Mcp) => {
            if let Err(err) = clink::mcp::run() {
                eprintln!("clink mcp error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Ok(Command::Demo { corner }) => {
            if let Err(err) = clink::ui::run_demo(corner) {
                eprintln!("clink demo error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            print_help();
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("clink {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}\n");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "\
clink {} — always-on-top interactive notifications for AI agents

USAGE:
    clink               Start the desktop tray daemon and overlay host
    clink mcp           Start the stdio MCP server (connects to the daemon)
    clink demo [corner] Open an interactive topmost overlay preview card
    clink --help        Show this help message
    clink --version     Show version information",
        env!("CARGO_PKG_VERSION")
    );
}
