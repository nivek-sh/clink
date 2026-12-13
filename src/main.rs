#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;

use clink::app::{PRODUCT_NAME, VERSION};
use clink::cli::{Command, parse_args};

fn main() -> ExitCode {
    let result = match parse_args(std::env::args().skip(1)) {
        Ok(Command::Daemon { background }) => clink::daemon::run(background),
        Ok(Command::Mcp { max_wait }) => clink::mcp::run(max_wait),
        Ok(Command::Quit { restart }) => clink::daemon::quit(restart),
        Ok(Command::Demo { corner }) => clink::ui::run_demo(corner),
        Ok(Command::Help) => {
            print_help();
            Ok(())
        }
        Ok(Command::Version) => {
            println!("clink {VERSION}");
            Ok(())
        }
        Err(err) => {
            eprintln!("error: {err}\n");
            print_help();
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("clink: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "\
{PRODUCT_NAME} {VERSION} — always-on-top interactive notifications for AI agents

USAGE:
    clink                     Start in the system tray, or open the settings if running
    clink --background        Start in the system tray without opening any window
    clink settings            Open the settings window
    clink mcp [--max-wait S]  Start the stdio MCP server (connects to the tray app)
    clink quit [--restart]    Ask the running tray app to exit
    clink demo [corner]       Show a sample question card
    clink --help              Show this help message
    clink --version           Show version information

--max-wait S makes `ask` answer \"pending\" after S seconds so clients with short tool
time limits (such as Codex) can keep waiting; clink detects Codex on its own."
    );
}
