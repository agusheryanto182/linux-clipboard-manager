use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use linux_clipboard_manager::config::settings::{AppSettings, ThemePreference};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::runtime_socket_path;

#[path = "../gui/settings_dialog.rs"]
mod settings_dialog;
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
    Clean {
        #[arg(long)]
        dry_run: bool,
    },
    Storage,
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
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

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    Show,
    Set { key: String, value: String },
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
        Command::Clean { dry_run } => match request_daemon(Request::Clean { dry_run })? {
            Response::Maintenance(report) => print_maintenance_report(report),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to clean request".into()),
        },
        Command::Storage => match request_daemon(Request::Storage)? {
            Response::Storage(usage) => println!(
                "entries: {}\nlogical text bytes: {}\ndatabase bytes: {}\nWAL bytes: {}\nSHM bytes: {}\nlast maintenance (Unix ms): {:?}",
                usage.entry_count,
                usage.logical_text_bytes,
                usage.database_bytes,
                usage.wal_bytes,
                usage.shm_bytes,
                usage.last_maintenance_at
            ),
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to storage request".into()),
        },
        Command::Config { command } => match command {
            ConfigCommand::Show => match request_daemon(Request::GetSettings)? {
                Response::Settings(settings) => {
                    print!("{}", toml::to_string_pretty(&settings)?);
                }
                Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
                _ => return Err("unexpected response to config show".into()),
            },
            ConfigCommand::Set { key, value } => {
                let mut settings = match request_daemon(Request::GetSettings)? {
                    Response::Settings(settings) => settings,
                    Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
                    _ => return Err("unexpected response to config set".into()),
                };
                set_config_value(&mut settings, &key, &value)?;
                match request_daemon(Request::UpdateSettings { settings })? {
                    Response::Settings(_) => println!("setting updated"),
                    Response::Error(code) => {
                        return Err(format!("daemon error: {code:?}").into());
                    }
                    _ => return Err("unexpected response to config update".into()),
                }
            }
        },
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

fn print_maintenance_report(
    report: linux_clipboard_manager::maintenance::cleaner::MaintenanceReport,
) {
    let action = if report.dry_run {
        "would remove"
    } else {
        "removed"
    };
    println!(
        "{action} {} expired and {} quota-evicted entries; logical bytes {} -> {}; physical bytes {} -> {}; pinned block: {}",
        report.expired_removed,
        report.limit_evicted,
        report.logical_before,
        report.logical_after,
        report.physical_before.physical_bytes(),
        report.physical_after.physical_bytes(),
        report.pinned_blocked
    );
}

fn set_config_value(
    settings: &mut AppSettings,
    key: &str,
    value: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    match key {
        "global_shortcut" => settings.global_shortcut = value.to_owned(),
        "automatic_startup" => settings.automatic_startup = parse_config_value(key, value)?,
        "recording_enabled" => settings.recording_enabled = parse_config_value(key, value)?,
        "max_history_entries" => settings.max_history_entries = parse_config_value(key, value)?,
        "max_entry_bytes" => settings.max_entry_bytes = parse_config_value(key, value)?,
        "max_history_bytes" => settings.max_history_bytes = parse_config_value(key, value)?,
        "retention_days" => settings.retention_days = parse_config_value(key, value)?,
        "automatic_cleaning" => settings.automatic_cleaning = parse_config_value(key, value)?,
        "automatic_backup" => settings.automatic_backup = parse_config_value(key, value)?,
        "respect_sensitive_hints" => {
            settings.respect_sensitive_hints = parse_config_value(key, value)?
        }
        "backup_frequency_days" => settings.backup_frequency_days = parse_config_value(key, value)?,
        "backup_retention" => settings.backup_retention = parse_config_value(key, value)?,
        "backup_storage_bytes" => settings.backup_storage_bytes = parse_config_value(key, value)?,
        "backup_location" if value == "default" || value == "none" => {
            settings.backup_location = None;
        }
        "backup_location" => settings.backup_location = Some(PathBuf::from(value)),
        "excluded_applications" => {
            settings.excluded_applications = if value.trim().is_empty() {
                Vec::new()
            } else {
                value.split(',').map(str::trim).map(str::to_owned).collect()
            };
        }
        "theme" => {
            settings.theme = match value {
                "mocha" => ThemePreference::Mocha,
                "system" => ThemePreference::System,
                _ => return Err("theme must be `mocha` or `system`".into()),
            };
        }
        _ => return Err(format!("unknown setting key: {key}").into()),
    }
    settings
        .validate()
        .map_err(|error| error.to_string().into())
}

fn parse_config_value<T>(key: &str, value: &str) -> Result<T, Box<dyn std::error::Error>>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    value
        .parse()
        .map_err(|error| format!("invalid value for {key}: {error}").into())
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
