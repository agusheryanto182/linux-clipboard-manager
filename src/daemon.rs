use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use age::secrecy::SecretString;

use crate::backup::portable::{PortableError, PortableHistory};
use crate::backup::{BackupCredentials, BackupManager, BackupWorker};
use crate::clipboard::x11::ClipboardBackend;
use crate::clipboard::x11::{ClipboardCommand, ClipboardControl};
use crate::config::paths::{
    ensure_config_directory, ensure_data_directory, resolve_config_directory,
    resolve_data_directory,
};
use crate::config::settings::{AppSettings, SettingsStore};
use crate::history::{HistoryClient, HistoryClientError, HistoryError, HistoryStore};
use crate::ipc::protocol::{CaptureState, DaemonStatus, ErrorCode, Request, Response};
use crate::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, runtime_socket_path,
    serve_with_handler,
};
use crate::maintenance::scheduler::{MaintenanceControl, MaintenanceScheduler};

pub struct DaemonService {
    history: HistoryClient,
    clipboard: ClipboardControl,
    started_at: Instant,
    recording: Arc<AtomicBool>,
    settings: Arc<Mutex<AppSettings>>,
    settings_store: Option<SettingsStore>,
    maintenance: Option<MaintenanceControl>,
    backup_worker: Option<BackupWorker>,
}

impl DaemonService {
    pub fn new(history: HistoryClient, clipboard: ClipboardControl, started_at: Instant) -> Self {
        Self {
            history,
            clipboard,
            started_at,
            recording: Arc::new(AtomicBool::new(true)),
            settings: Arc::new(Mutex::new(AppSettings::default())),
            settings_store: None,
            maintenance: None,
            backup_worker: None,
        }
    }

    pub fn new_with_settings(
        history: HistoryClient,
        clipboard: ClipboardControl,
        settings_store: SettingsStore,
        settings: AppSettings,
        started_at: Instant,
    ) -> Self {
        Self {
            history,
            clipboard,
            started_at,
            recording: Arc::new(AtomicBool::new(settings.recording_enabled)),
            settings: Arc::new(Mutex::new(settings)),
            settings_store: Some(settings_store),
            maintenance: None,
            backup_worker: None,
        }
    }

    pub fn new_with_scheduler(
        history: HistoryClient,
        clipboard: ClipboardControl,
        settings_store: SettingsStore,
        settings: AppSettings,
        started_at: Instant,
        maintenance: MaintenanceControl,
    ) -> Self {
        let mut service =
            Self::new_with_settings(history, clipboard, settings_store, settings, started_at);
        service.maintenance = Some(maintenance);
        service
    }

    pub fn with_backup_worker(mut self, backup_worker: BackupWorker) -> Self {
        self.recording = backup_worker.recording_state();
        self.settings = backup_worker.settings_state();
        self.backup_worker = Some(backup_worker);
        self
    }

    pub fn handle_request(&mut self, request: Request) -> Result<Response, ServerError> {
        if self
            .backup_worker
            .as_ref()
            .is_some_and(BackupWorker::is_restore_running)
            && !matches!(
                &request,
                Request::Status | Request::BackupStatus { .. } | Request::Shutdown
            )
        {
            return Ok(Response::Error(ErrorCode::TemporarilyUnavailable));
        }
        let response = match request {
            Request::Ping => Response::Pong,
            Request::Status => Response::Status(DaemonStatus {
                daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
                uptime_seconds: self.started_at.elapsed().as_secs(),
                capture: if self.recording.load(Ordering::Acquire) {
                    CaptureState::Recording
                } else {
                    CaptureState::Paused
                },
            }),
            Request::GetSettings => Response::Settings(self.current_settings()),
            Request::UpdateSettings { settings } => return Ok(self.update_settings(settings)),
            Request::Page { offset, limit } => match self.history.page(offset, limit) {
                Ok(entries) => Response::Entries(entries),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Search {
                query,
                offset,
                limit,
            } => match self.history.search(query, offset, limit) {
                Ok(entries) => Response::Entries(entries),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::GetText { id } => match self.history.get_text(id) {
                Ok(text) => Response::Text(text),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Restore { id } => match self.history.get_text(id) {
                Ok(Some(text)) => match self
                    .clipboard
                    .send(ClipboardCommand::SetClipboardText(text))
                {
                    Ok(()) => Response::Ack,
                    Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
                },
                Ok(None) => Response::Error(ErrorCode::NotFound),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Pause => match self.clipboard.send(ClipboardCommand::Pause) {
                Ok(()) => {
                    self.recording.store(false, Ordering::Release);
                    Response::Ack
                }
                Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::Resume => match self.clipboard.send(ClipboardCommand::Resume) {
                Ok(()) => {
                    self.recording.store(true, Ordering::Release);
                    Response::Ack
                }
                Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::Pin { id, pinned } => match self.history.set_pinned(id, pinned) {
                Ok(changed) => Response::Changed(changed),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Delete { id } => match self.history.delete(id) {
                Ok(changed) => Response::Changed(changed),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Clean { dry_run } => match self.history.clean(dry_run) {
                Ok(report) => Response::Maintenance(report),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::Storage => match self.history.storage_usage() {
                Ok(usage) => Response::Storage(usage),
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::SetupBackupKey => match &self.backup_worker {
                Some(backup) => match backup.start_setup_key() {
                    Ok(job_id) => Response::BackupStarted { job_id },
                    Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
                },
                None => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::CreateBackup { passphrase } => self.start_backup(passphrase),
            Request::RestoreBackup {
                file_name,
                passphrase,
                confirmed,
            } => self.start_restore(file_name, passphrase, confirmed),
            Request::BackupStatus { job_id } => match &self.backup_worker {
                Some(backup) => match backup.status(job_id) {
                    Some(status) => Response::BackupStatus { job_id, status },
                    None => Response::Error(ErrorCode::NotFound),
                },
                None => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::ListBackups => match &self.backup_worker {
                Some(backup) => match backup.list_backups() {
                    Ok(backups) => Response::Backups(backups),
                    Err(_) => Response::Error(ErrorCode::BackupFailed),
                },
                None => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::ExportPortable { path, confirmed } => self.export_portable(path, confirmed),
            Request::ImportPortable { path } => self.import_portable(path),
            Request::ClearUnpinned => match self.history.clear_unpinned() {
                Ok(removed) => Response::HistoryCleared { removed },
                Err(error) => Response::Error(map_history_error(error)),
            },
            Request::ClearAllData { confirmed } => self.clear_all_data(confirmed),
            Request::Shutdown => Response::Error(ErrorCode::InvalidRequest),
        };
        Ok(response)
    }

    fn update_settings(&mut self, settings: AppSettings) -> Response {
        if settings.validate().is_err() {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        if settings.automatic_backup {
            return Response::Error(ErrorCode::SecureSetupRequired);
        }
        if !settings.respect_sensitive_hints {
            return Response::Error(ErrorCode::UnsupportedFeature);
        }
        let Some(settings_store) = self.settings_store.as_ref() else {
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        };
        let previous_settings = self.current_settings();
        let previous_limits = previous_settings.history_limits();
        if let Err(error) = self.history.update_limits(settings.history_limits()) {
            return Response::Error(map_history_error(error));
        }

        let recording_changed = settings.recording_enabled != previous_settings.recording_enabled;
        let exclusions_changed =
            settings.excluded_applications != previous_settings.excluded_applications;
        if recording_changed {
            let command = if settings.recording_enabled {
                ClipboardCommand::Resume
            } else {
                ClipboardCommand::Pause
            };
            if self.clipboard.send(command).is_err() {
                let _ = self.history.update_limits(previous_limits);
                return Response::Error(ErrorCode::TemporarilyUnavailable);
            }
        }
        if exclusions_changed
            && self
                .clipboard
                .send(ClipboardCommand::SetExcludedApplications(
                    settings.excluded_applications.clone(),
                ))
                .is_err()
        {
            let _ = self.history.update_limits(previous_limits);
            if recording_changed {
                let rollback = if previous_settings.recording_enabled {
                    ClipboardCommand::Resume
                } else {
                    ClipboardCommand::Pause
                };
                let _ = self.clipboard.send(rollback);
            }
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        }

        if settings_store.save_atomic(&settings).is_err() {
            let _ = self.history.update_limits(previous_limits);
            if recording_changed {
                let rollback = if previous_settings.recording_enabled {
                    ClipboardCommand::Resume
                } else {
                    ClipboardCommand::Pause
                };
                let _ = self.clipboard.send(rollback);
            }
            if exclusions_changed {
                let _ = self
                    .clipboard
                    .send(ClipboardCommand::SetExcludedApplications(
                        previous_settings.excluded_applications.clone(),
                    ));
            }
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        }
        self.recording
            .store(settings.recording_enabled, Ordering::Release);
        if settings.automatic_cleaning != previous_settings.automatic_cleaning
            && let Some(maintenance) = &self.maintenance
        {
            maintenance.set_enabled(settings.automatic_cleaning);
        }
        *self
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = settings.clone();
        Response::Settings(settings)
    }

    fn current_settings(&self) -> AppSettings {
        self.settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn export_portable(&self, path: String, confirmed: bool) -> Response {
        if !confirmed || path.len() > 4096 {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let exported_at = current_time_millis();
        let portable = match self.history.export_portable_history(exported_at) {
            Ok(portable) => portable,
            Err(error) => return Response::Error(map_history_error(error)),
        };
        match portable.write_export(&path, true) {
            Ok(bytes) => Response::PortableExported { bytes },
            Err(error) => Response::Error(map_portable_error(error)),
        }
    }

    fn import_portable(&self, path: String) -> Response {
        if path.len() > 4096 {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let portable = match PortableHistory::read_import(&path) {
            Ok(portable) => portable,
            Err(error) => return Response::Error(map_portable_error(error)),
        };
        match self.history.import_portable_history(portable) {
            Ok(report) => Response::PortableImported(report),
            Err(error) => Response::Error(map_history_error(error)),
        }
    }

    fn clear_all_data(&self, confirmed: bool) -> Response {
        if !confirmed {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let Some(backups) = self.backup_worker.as_ref() else {
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        };
        if backups.is_busy() {
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        }
        let backup_count_before = match backups.list_backups() {
            Ok(backups) => backups.len().min(u32::MAX as usize) as u32,
            Err(_) => return Response::Error(ErrorCode::BackupFailed),
        };
        let settings = self.current_settings();
        let was_recording = self.recording.load(Ordering::Acquire);
        if was_recording
            && self
                .clipboard
                .pause_and_wait(std::time::Duration::from_secs(3))
                .is_err()
        {
            let resumed = self
                .clipboard
                .resume_and_wait(std::time::Duration::from_secs(3))
                .is_ok();
            self.recording
                .store(was_recording && resumed, Ordering::Release);
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        }
        self.recording.store(false, Ordering::Release);
        if let Some(maintenance) = &self.maintenance {
            maintenance.set_enabled(false);
        }
        let history_removed = match self.history.clear_all() {
            Ok(removed) => removed,
            Err(error) => {
                self.resume_after_clear(was_recording, settings.automatic_cleaning);
                return Response::Error(map_history_error(error));
            }
        };
        let deletion = backups.delete_all_backups();
        let backups_removed = deletion.as_ref().map_or(0, |report| report.removed);
        let backups_remaining = backups
            .list_backups()
            .map(|backups| backups.len().min(u32::MAX as usize) as u32)
            .unwrap_or_else(|_| backup_count_before.saturating_sub(backups_removed));
        self.resume_after_clear(was_recording, settings.automatic_cleaning);
        Response::DataDeleted {
            history_removed,
            backups_removed,
            backups_remaining,
            recording_paused: was_recording && !self.recording.load(Ordering::Acquire),
        }
    }

    fn resume_after_clear(&self, was_recording: bool, automatic_cleaning: bool) {
        if let Some(maintenance) = &self.maintenance {
            maintenance.set_enabled(automatic_cleaning);
        }
        if was_recording
            && self
                .clipboard
                .resume_and_wait(std::time::Duration::from_secs(3))
                .is_ok()
        {
            self.recording.store(true, Ordering::Release);
        }
    }

    fn start_backup(&self, passphrase: Option<crate::ipc::protocol::IpcSecret>) -> Response {
        let Some(backup_worker) = &self.backup_worker else {
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        };
        let passphrase =
            passphrase.map(|secret| SecretString::from(secret.expose_secret().to_owned()));
        match backup_worker.start_create(passphrase) {
            Ok(job_id) => Response::BackupStarted { job_id },
            Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
        }
    }

    fn start_restore(
        &self,
        file_name: String,
        passphrase: Option<crate::ipc::protocol::IpcSecret>,
        confirmed: bool,
    ) -> Response {
        if !confirmed {
            return Response::Error(ErrorCode::InvalidRequest);
        }
        let Some(backup_worker) = &self.backup_worker else {
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        };
        let previous_settings = self.current_settings();
        let was_recording = self.recording.load(Ordering::Acquire);
        if was_recording
            && self
                .clipboard
                .pause_and_wait(std::time::Duration::from_secs(3))
                .is_err()
        {
            let resumed = self
                .clipboard
                .resume_and_wait(std::time::Duration::from_secs(3))
                .is_ok();
            self.recording
                .store(was_recording && resumed, Ordering::Release);
            return Response::Error(ErrorCode::TemporarilyUnavailable);
        }
        self.recording.store(false, Ordering::Release);
        if let Some(maintenance) = &self.maintenance {
            maintenance.set_enabled(false);
        }
        let credentials = match passphrase {
            Some(passphrase) => BackupCredentials::Passphrase(SecretString::from(
                passphrase.expose_secret().to_owned(),
            )),
            None => BackupCredentials::SecretService,
        };
        match backup_worker.start_restore(
            file_name,
            credentials,
            previous_settings.clone(),
            was_recording,
        ) {
            Ok(job_id) => Response::BackupStarted { job_id },
            Err(_) => {
                if let Some(maintenance) = &self.maintenance {
                    maintenance.set_enabled(previous_settings.automatic_cleaning);
                }
                if was_recording
                    && self
                        .clipboard
                        .resume_and_wait(std::time::Duration::from_secs(3))
                        .is_ok()
                {
                    self.recording.store(true, Ordering::Release);
                }
                Response::Error(ErrorCode::TemporarilyUnavailable)
            }
        }
    }
}

fn map_history_error(error: HistoryClientError) -> ErrorCode {
    match error {
        HistoryClientError::QueueFull
        | HistoryClientError::Stopped
        | HistoryClientError::Timeout => ErrorCode::TemporarilyUnavailable,
        HistoryClientError::History(error) => match error {
            HistoryError::PinnedCapacityExceeded
            | HistoryError::ItemExceedsHistoryBudget { .. }
            | HistoryError::SnapshotTooLarge { .. } => ErrorCode::CapacityBlocked,
            HistoryError::EntryTooLarge { .. }
            | HistoryError::EmptyText
            | HistoryError::InvalidSnapshot
            | HistoryError::InvalidPortableData
            | HistoryError::InvalidLimits
            | HistoryError::SearchQueryTooLarge { .. }
            | HistoryError::ResultLimitExceeded { .. } => ErrorCode::InvalidRequest,
            HistoryError::Sqlite(_)
            | HistoryError::RestoreSqlite { .. }
            | HistoryError::Io(_)
            | HistoryError::UnsafePath(_)
            | HistoryError::JournalModeUnavailable
            | HistoryError::UnsupportedSchema(_) => ErrorCode::TemporarilyUnavailable,
        },
    }
}

fn map_portable_error(error: PortableError) -> ErrorCode {
    match error {
        PortableError::Io(_) => ErrorCode::TemporarilyUnavailable,
        PortableError::TooLarge { .. } => ErrorCode::CapacityBlocked,
        PortableError::ConfirmationRequired | PortableError::Invalid => ErrorCode::InvalidRequest,
        PortableError::UnsupportedVersion(_) => ErrorCode::UnsupportedVersion,
        PortableError::Json(_) | PortableError::TargetExists(_) | PortableError::UnsafeFile(_) => {
            ErrorCode::InvalidRequest
        }
    }
}

fn current_time_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

pub fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    run_with_selection("CLIPBOARD")
}

pub fn run_with_selection(selection_name: &str) -> Result<(), Box<dyn Error + Send + Sync>> {
    let socket_path = runtime_socket_path()?;
    let runtime_root = socket_path
        .parent()
        .and_then(|directory| directory.parent())
        .ok_or_else(|| std::io::Error::other("invalid XDG runtime socket path"))?;
    let xdg_data_home = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let xdg_config_home = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_directory = resolve_data_directory(xdg_data_home.as_deref(), home.as_deref())?;
    let config_directory = resolve_config_directory(xdg_config_home.as_deref(), home.as_deref())?;
    run_with_paths(
        runtime_root,
        &config_directory,
        &data_directory,
        selection_name,
    )
}

pub fn run_with_paths(
    runtime_root: &Path,
    config_directory: &Path,
    data_directory: &Path,
    selection_name: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime_directory = ensure_runtime_directory(runtime_root)?;
    let config_directory = ensure_config_directory(config_directory)?;
    let data_directory = ensure_data_directory(data_directory)?;
    let socket_path = runtime_directory.join("daemon.sock");
    let settings_store = SettingsStore::open(&config_directory)?;
    let mut settings = settings_store.load_or_default()?;
    if !settings.respect_sensitive_hints {
        settings.respect_sensitive_hints = true;
        settings_store.save_atomic(&settings)?;
        eprintln!(
            "clipboardd: sensitive-content hints are unavailable in the X11 backend; preference reset to safe default"
        );
    }
    if settings.automatic_backup {
        settings.automatic_backup = false;
        settings_store.save_atomic(&settings)?;
        eprintln!("clipboardd: automatic backup disabled until secure key setup is configured");
    }
    let backup_directory = match settings.backup_location.as_deref() {
        Some(path) => ensure_data_directory(path)?,
        None => ensure_data_directory(&data_directory.join("backups"))?,
    };
    let store = HistoryStore::open_with_limits(
        &data_directory.join("history.db"),
        settings.history_limits(),
    )?;
    let (history, history_worker) = HistoryClient::spawn(store, 64)?;
    let mut scheduler =
        match MaintenanceScheduler::spawn(history.clone(), settings.automatic_cleaning) {
            Ok(scheduler) => scheduler,
            Err(error) => {
                let _ = history.shutdown();
                let _ = history_worker.join();
                return Err(error.into());
            }
        };
    let maintenance_control = scheduler.control();
    let (backend, clipboard) = match ClipboardBackend::connect_with_configuration(
        None,
        selection_name,
        settings.recording_enabled,
        settings.excluded_applications.clone(),
    ) {
        Ok(backend) => backend,
        Err(error) => {
            scheduler.shutdown();
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error);
        }
    };
    let mut backup_worker = match BackupWorker::spawn(
        BackupManager::new(backup_directory),
        history.clone(),
        config_directory.clone(),
        clipboard.clone(),
        maintenance_control.clone(),
        settings.clone(),
    ) {
        Ok(worker) => worker,
        Err(error) => {
            drop(backend);
            drop(clipboard);
            scheduler.shutdown();
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error.into());
        }
    };
    let shutdown_control = clipboard.clone();
    let backend_history = history.clone();
    let backend_thread = match thread::Builder::new()
        .name("clipboard-x11".to_owned())
        .spawn(move || backend.run(backend_history))
    {
        Ok(thread) => thread,
        Err(error) => {
            backup_worker.shutdown();
            scheduler.shutdown();
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error.into());
        }
    };

    let listener = match bind_daemon_socket(&socket_path) {
        Ok(listener) => listener,
        Err(error) => {
            let _ = shutdown_control.shutdown();
            let _ = backend_thread.join();
            backup_worker.shutdown();
            scheduler.shutdown();
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error.into());
        }
    };
    let started_at = Instant::now();
    let mut service = DaemonService::new_with_scheduler(
        history.clone(),
        clipboard,
        settings_store,
        settings,
        started_at,
        maintenance_control,
    )
    .with_backup_worker(backup_worker);
    let server_result = serve_with_handler(listener, &socket_path, |request| {
        service.handle_request(request)
    });

    let backend_shutdown_result = shutdown_control.shutdown();
    let backend_result = match backend_thread.join() {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::other("clipboard X11 thread panicked").into()),
    };
    scheduler.shutdown();
    let history_shutdown_result = history.shutdown();
    let history_result = history_worker
        .join()
        .map_err(|_| std::io::Error::other("history worker thread panicked"));

    server_result?;
    backend_shutdown_result?;
    backend_result?;
    history_shutdown_result.map_err(|error| std::io::Error::other(error.to_string()))?;
    history_result?;
    Ok(())
}
