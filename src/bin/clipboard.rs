use std::process::ExitCode;

use clap::{Parser, Subcommand};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::runtime_socket_path;

#[derive(Debug, Parser)]
#[command(name = "clipboard", version, about = "Local text clipboard history")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Status,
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
        Command::Status => match request_daemon(Request::Status)? {
            Response::Status(status) => println!(
                "clipboardd {}: {:?}, uptime {}s",
                status.daemon_version, status.capture, status.uptime_seconds
            ),
            Response::Pong => println!("clipboardd is running"),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
        },
        Command::Daemon {
            command: DaemonCommand::Stop,
        } => match request_daemon(Request::Shutdown)? {
            Response::Pong => println!("clipboardd stopped"),
            Response::Status(_) => return Err("unexpected status response to stop request".into()),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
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

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clipboard: {error}");
            ExitCode::FAILURE
        }
    }
}
