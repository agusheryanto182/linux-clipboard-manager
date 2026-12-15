use std::process::ExitCode;

use clap::{Parser, Subcommand};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::runtime_socket_path;

#[path = "../gui/window.rs"]
mod window;

#[derive(Debug, Parser)]
#[command(name = "clipboard", version, about = "Local text clipboard history")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Status,
    Toggle,
    Show {
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    Search {
        query: String,
        #[arg(long, default_value_t = 0)]
        offset: u32,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    Copy {
        id: i64,
    },
    Pause,
    Resume,
    Pin {
        id: i64,
    },
    Unpin {
        id: i64,
    },
    Delete {
        id: i64,
        #[arg(long)]
        yes: bool,
    },
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    Stop,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Toggle => window::run_gui_toggle()?,
        Command::Status => match request_daemon(Request::Status)? {
            Response::Status(status) => println!(
                "clipboardd {}: {:?}, uptime {}s",
                status.daemon_version, status.capture, status.uptime_seconds
            ),
            Response::Pong => println!("clipboardd is running"),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to status request".into()),
        },
        Command::Show { offset, limit } => {
            print_entries(request_entries(Request::Page { offset, limit })?);
        }
        Command::Search {
            query,
            offset,
            limit,
        } => {
            print_entries(request_entries(Request::Search {
                query,
                offset,
                limit,
            })?);
        }
        Command::Copy { id } => match request_daemon(Request::Restore { id })? {
            Response::Ack => println!("restored clipboard entry {id}"),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to copy request".into()),
        },
        Command::Pause => command_ack(Request::Pause, "recording paused")?,
        Command::Resume => command_ack(Request::Resume, "recording resumed")?,
        Command::Pin { id } => command_changed(Request::Pin { id, pinned: true }, id, "pinned")?,
        Command::Unpin { id } => {
            command_changed(Request::Pin { id, pinned: false }, id, "unpinned")?
        }
        Command::Delete { id, yes } => {
            if !yes {
                return Err("deleting a history item requires explicit --yes confirmation".into());
            }
            command_changed(Request::Delete { id }, id, "deleted")?;
        }
        Command::Daemon {
            command: DaemonCommand::Stop,
        } => match request_daemon(Request::Shutdown)? {
            Response::Pong => println!("clipboardd stopped"),
            Response::Status(_) => return Err("unexpected status response to stop request".into()),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to daemon stop request".into()),
        },
    }
    Ok(())
}

fn request_daemon(message: Request) -> Result<Response, Box<dyn std::error::Error>> {
    let response = request(
        &runtime_socket_path()?,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: message,
        },
    )?;
    Ok(response.response)
}

fn request_entries(
    request: Request,
) -> Result<Vec<linux_clipboard_manager::history::EntrySummary>, Box<dyn std::error::Error>> {
    match request_daemon(request)? {
        Response::Entries(entries) => Ok(entries),
        Response::Error(code) => Err(format!("daemon error: {code:?}").into()),
        _ => Err("unexpected response to history query".into()),
    }
}

fn command_ack(request: Request, message: &str) -> Result<(), Box<dyn std::error::Error>> {
    match request_daemon(request)? {
        Response::Ack => {
            println!("{message}");
            Ok(())
        }
        Response::Error(code) => Err(format!("daemon error: {code:?}").into()),
        _ => Err("unexpected response to command".into()),
    }
}

fn command_changed(
    request: Request,
    id: i64,
    action: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    match request_daemon(request)? {
        Response::Changed(true) => {
            println!("{action} clipboard entry {id}");
            Ok(())
        }
        Response::Changed(false)
        | Response::Error(linux_clipboard_manager::ipc::protocol::ErrorCode::NotFound) => {
            Err(format!("clipboard entry {id} was not found").into())
        }
        Response::Error(code) => Err(format!("daemon error: {code:?}").into()),
        _ => Err("unexpected response to history command".into()),
    }
}

fn print_entries(entries: Vec<linux_clipboard_manager::history::EntrySummary>) {
    for entry in entries {
        let pinned = if entry.pinned { " pinned" } else { "" };
        println!(
            "{}\t{}{}\t{}",
            entry.id, entry.copied_at, pinned, entry.preview
        );
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clipboard: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::Parser;

    #[test]
    fn toggle_subcommand_parses() {
        let cli = Cli::try_parse_from(["clipboard", "toggle"]).unwrap();

        assert!(matches!(cli.command, Command::Toggle));
    }
}
