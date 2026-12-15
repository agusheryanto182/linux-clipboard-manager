use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::{ExposeSecret, SecretString};
use clap::{Parser, Subcommand};
use linux_clipboard_manager::backup::BackupJobStatus;
use linux_clipboard_manager::config::settings::{AppSettings, ThemePreference};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    IpcSecret, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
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
    Clear {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        yes: bool,
    },
    Export {
        path: PathBuf,
        #[arg(long)]
        yes: bool,
    },
    Import {
        path: PathBuf,
    },
    Restore {
        file_name: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        passphrase: bool,
    },
    Backup {
        #[command(subcommand)]
        command: Option<BackupCommand>,
    },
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

#[derive(Debug, Subcommand)]
enum BackupCommand {
    List,
    Setup,
    Create {
        #[arg(long)]
        passphrase: bool,
    },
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
        Command::Clear { all: false, .. } => match request_daemon(Request::ClearUnpinned)? {
            Response::HistoryCleared { removed } => {
                println!("cleared {removed} unpinned entries; pinned entries remain");
            }
            Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
            _ => return Err("unexpected response to clear request".into()),
        },
        Command::Clear { all: true, yes } => {
            if !yes {
                return Err(
                    "clearing all history and backups requires explicit --yes confirmation".into(),
                );
            }
            match request_daemon(Request::ClearAllData { confirmed: true })? {
                Response::DataDeleted {
                    history_removed,
                    backups_removed,
                    backups_remaining,
                    recording_paused,
                } => {
                    println!(
                        "deleted {history_removed} history entries and {backups_removed} backups; {backups_remaining} backups remain"
                    );
                    if recording_paused {
                        eprintln!(
                            "recording remains paused because the desktop backend did not acknowledge resume"
                        );
                    }
                }
                Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
                _ => return Err("unexpected response to clear-all request".into()),
            }
        }
        Command::Export { path, yes } => {
            if !yes {
                return Err(
                    "plaintext clipboard export requires explicit --yes confirmation".into(),
                );
            }
            eprintln!(
                "WARNING: this JSON export is plaintext and may contain sensitive clipboard data."
            );
            let path = absolute_user_path(path)?;
            match request_daemon(Request::ExportPortable {
                path: path.to_string_lossy().into_owned(),
                confirmed: true,
            })? {
                Response::PortableExported { bytes } => {
                    println!("plaintext JSON export created: {} bytes", bytes);
                }
                Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
                _ => return Err("unexpected response to export request".into()),
            }
        }
        Command::Import { path } => {
            let path = absolute_user_path(path)?;
            match request_daemon(Request::ImportPortable {
                path: path.to_string_lossy().into_owned(),
            })? {
                Response::PortableImported(report) => println!(
                    "imported {} entries; {} duplicates skipped",
                    report.inserted, report.duplicates
                ),
                Response::Error(code) => return Err(format!("daemon error: {code:?}").into()),
                _ => return Err("unexpected response to import request".into()),
            }
        }
        Command::Restore {
            file_name,
            yes,
            passphrase,
        } => {
            if !yes {
                return Err("restoring history requires explicit --yes confirmation".into());
            }
            let passphrase = if passphrase {
                Some(prompt_backup_passphrase()?)
            } else {
                None
            };
            let job_id = match request_daemon(Request::RestoreBackup {
                file_name,
                passphrase,
                confirmed: true,
            })? {
                Response::BackupStarted { job_id } => job_id,
                Response::Error(code) => return Err(backup_error_message(code).into()),
                _ => return Err("unexpected response to restore request".into()),
            };
            match wait_for_backup_job(job_id)? {
                BackupJobStatus::Restored(report) => {
                    println!(
                        "restored {} entries; recovery snapshot {}",
                        report.restored_entries, report.recovery_backup
                    );
                    if !report.runtime_controls_applied {
                        eprintln!(
                            "restore completed, but desktop controls did not fully reload; recording may remain paused"
                        );
                    }
                }
                _ => return Err("unexpected restore job result".into()),
            }
        }
        Command::Backup { command } => match command {
            None => create_backup(None)?,
            Some(BackupCommand::List) => match request_daemon(Request::ListBackups)? {
                Response::Backups(backups) => {
                    for backup in backups {
                        println!(
                            "{}\t{} bytes\t{}",
                            backup.file_name, backup.bytes, backup.created_at
                        );
                    }
                }
                Response::Error(code) => return Err(backup_error_message(code).into()),
                _ => return Err("unexpected response to backup list".into()),
            },
            Some(BackupCommand::Setup) => {
                let job_id = match request_daemon(Request::SetupBackupKey)? {
                    Response::BackupStarted { job_id } => job_id,
                    Response::Error(code) => return Err(backup_error_message(code).into()),
                    _ => return Err("unexpected response to backup setup".into()),
                };
                match wait_for_backup_job(job_id)? {
                    BackupJobStatus::KeySetupComplete => println!(
                        "Secret Service identity created. Automatic backups remain disabled until a portable recovery export is configured."
                    ),
                    _ => return Err("unexpected backup setup job result".into()),
                }
            }
            Some(BackupCommand::Create { passphrase }) => {
                let passphrase = if passphrase {
                    Some(prompt_backup_passphrase()?)
                } else {
                    None
                };
                create_backup(passphrase)?;
            }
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

fn absolute_user_path(path: PathBuf) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if path.as_os_str().len() > 4096 {
        return Err("path exceeds maximum length".into());
    }
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn create_backup(passphrase: Option<IpcSecret>) -> Result<(), Box<dyn std::error::Error>> {
    let job_id = match request_daemon(Request::CreateBackup { passphrase })? {
        Response::BackupStarted { job_id } => job_id,
        Response::Error(code) => return Err(backup_error_message(code).into()),
        _ => return Err("unexpected response to backup request".into()),
    };
    match wait_for_backup_job(job_id)? {
        BackupJobStatus::BackupCreated(receipt) => {
            println!(
                "encrypted backup {}: {} bytes, created at {}",
                receipt.file_name, receipt.bytes, receipt.created_at
            );
            if receipt.rotation.removed > 0 {
                println!("rotated out {} older backups", receipt.rotation.removed);
            }
            if receipt.rotation.budget_exceeded {
                eprintln!("backup storage remains above the configured budget");
            }
            if let Some(warning) = receipt.rotation_warning {
                eprintln!("backup created; rotation warning: {warning}");
            }
            Ok(())
        }
        _ => Err("unexpected backup job result".into()),
    }
}

fn prompt_backup_passphrase() -> Result<IpcSecret, Box<dyn std::error::Error>> {
    let first = SecretString::from(rpassword::prompt_password(
        "Enter backup passphrase (minimum 12 characters): ",
    )?);
    let confirmation =
        SecretString::from(rpassword::prompt_password("Confirm backup passphrase: ")?);
    if first.expose_secret() != confirmation.expose_secret() {
        return Err("backup passphrases do not match".into());
    }
    Ok(IpcSecret::new(first.expose_secret().to_owned()))
}

fn wait_for_backup_job(job_id: u64) -> Result<BackupJobStatus, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(10 * 60);
    loop {
        match request_daemon(Request::BackupStatus { job_id })? {
            Response::BackupStatus {
                job_id: response_id,
                status,
            } if response_id == job_id => match status {
                BackupJobStatus::Running => {}
                BackupJobStatus::Failed(code) => {
                    return Err(backup_error_message(code).into());
                }
                complete => return Ok(complete),
            },
            Response::Error(code) => return Err(backup_error_message(code).into()),
            _ => return Err("unexpected response to backup job status".into()),
        }
        if Instant::now() >= deadline {
            return Err("backup job timed out".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn backup_error_message(code: linux_clipboard_manager::ipc::protocol::ErrorCode) -> String {
    match code {
        linux_clipboard_manager::ipc::protocol::ErrorCode::SecureSetupRequired => {
            "secure backup identity is unavailable; run `clipboard backup setup` or use `clipboard backup create --passphrase`. Automatic backup remains disabled.".to_owned()
        }
        linux_clipboard_manager::ipc::protocol::ErrorCode::BackupFailed => {
            "encrypted backup failed; history was not interrupted".to_owned()
        }
        _ => format!("daemon error: {code:?}"),
    }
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
    use super::{BackupCommand, Cli, Command};
    use clap::Parser;

    #[test]
    fn toggle_subcommand_parses() {
        let cli = Cli::try_parse_from(["clipboard", "toggle"]).unwrap();

        assert!(matches!(cli.command, Command::Toggle));
    }

    #[test]
    fn backup_without_subcommand_parses() {
        let cli = Cli::try_parse_from(["clipboard", "backup"]).unwrap();

        assert!(matches!(cli.command, Command::Backup { command: None }));
    }

    #[test]
    fn backup_setup_subcommand_parses() {
        let cli = Cli::try_parse_from(["clipboard", "backup", "setup"]).unwrap();

        assert!(matches!(
            cli.command,
            Command::Backup {
                command: Some(BackupCommand::Setup)
            }
        ));
    }

    #[test]
    fn backup_passphrase_option_parses() {
        let cli = Cli::try_parse_from(["clipboard", "backup", "create", "--passphrase"]).unwrap();

        assert!(matches!(
            cli.command,
            Command::Backup {
                command: Some(BackupCommand::Create { passphrase: true })
            }
        ));
    }

    #[test]
    fn restore_requires_explicit_confirmation_and_accepts_hidden_passphrase_mode() {
        let cli = Cli::try_parse_from([
            "clipboard",
            "restore",
            "backup-123.age",
            "--yes",
            "--passphrase",
        ])
        .unwrap();

        assert!(matches!(
            cli.command,
            Command::Restore {
                file_name,
                yes: true,
                passphrase: true
            } if file_name == "backup-123.age"
        ));
    }

    #[test]
    fn clear_all_confirmation_flag_parses() {
        let cli = Cli::try_parse_from(["clipboard", "clear", "--all", "--yes"]).unwrap();

        assert!(matches!(
            cli.command,
            Command::Clear {
                all: true,
                yes: true
            }
        ));
    }

    #[test]
    fn plaintext_export_confirmation_flag_parses() {
        let cli = Cli::try_parse_from(["clipboard", "export", "history.json", "--yes"]).unwrap();

        assert!(matches!(cli.command, Command::Export { yes: true, .. }));
    }
}
