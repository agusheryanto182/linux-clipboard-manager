use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::clipboard::x11::ClipboardControl;
use crate::config::settings::{AppSettings, SettingsStore};
use crate::history::HistoryClient;
use crate::ipc::protocol::ErrorCode;
use crate::maintenance::scheduler::MaintenanceControl;

use super::{
    BackupCredentials, BackupDeletionReport, BackupError, BackupInfo, BackupManager, BackupReceipt,
    RestoreReport,
};

const MAX_BACKUP_JOB_HISTORY: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BackupJobStatus {
    Running,
    BackupCreated(BackupReceipt),
    Restored(RestoreReport),
    KeySetupComplete,
    Failed(ErrorCode),
}

pub struct BackupWorker {
    manager: BackupManager,
    sender: SyncSender<BackupCommand>,
    state: Arc<Mutex<BackupWorkerState>>,
    settings: Arc<Mutex<AppSettings>>,
    recording: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

struct BackupWorkerState {
    next_id: u64,
    active_job: Option<u64>,
    active_restore: bool,
    stopped: bool,
    jobs: VecDeque<(u64, BackupJobStatus)>,
}

struct BackupWorkerContext {
    manager: BackupManager,
    history: HistoryClient,
    config_directory: PathBuf,
    settings: Arc<Mutex<AppSettings>>,
    recording: Arc<AtomicBool>,
    clipboard: ClipboardControl,
    maintenance: MaintenanceControl,
}

enum BackupCommand {
    Create {
        id: u64,
        passphrase: Option<SecretString>,
    },
    SetupKey {
        id: u64,
    },
    Restore {
        id: u64,
        file_name: String,
        credentials: BackupCredentials,
        previous_settings: AppSettings,
        was_recording: bool,
    },
    Shutdown,
}

#[derive(Debug, Eq, PartialEq)]
pub enum BackupWorkerError {
    Busy,
    Stopped,
    IdOverflow,
}

impl std::fmt::Display for BackupWorkerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => formatter.write_str("a backup operation is already running"),
            Self::Stopped => formatter.write_str("backup worker has stopped"),
            Self::IdOverflow => formatter.write_str("backup job id overflowed"),
        }
    }
}

impl std::error::Error for BackupWorkerError {}

impl BackupWorker {
    pub fn spawn(
        manager: BackupManager,
        history: HistoryClient,
        config_directory: PathBuf,
        clipboard: ClipboardControl,
        maintenance: MaintenanceControl,
        settings: AppSettings,
    ) -> Result<Self, io::Error> {
        let worker_manager = manager.clone();
        let settings = Arc::new(Mutex::new(settings));
        let recording = Arc::new(AtomicBool::new(
            settings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recording_enabled,
        ));
        let (sender, receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(BackupWorkerState {
            next_id: 0,
            active_job: None,
            active_restore: false,
            stopped: false,
            jobs: VecDeque::new(),
        }));
        let worker_state = Arc::clone(&state);
        let context = BackupWorkerContext {
            manager: worker_manager,
            history,
            config_directory,
            settings: Arc::clone(&settings),
            recording: Arc::clone(&recording),
            clipboard,
            maintenance,
        };
        let worker = thread::Builder::new()
            .name("clipboard-backup".to_owned())
            .spawn(move || backup_loop(context, receiver, worker_state))?;
        Ok(Self {
            manager,
            sender,
            state,
            settings,
            recording,
            worker: Some(worker),
        })
    }

    pub fn start_create(&self, passphrase: Option<SecretString>) -> Result<u64, BackupWorkerError> {
        self.start(|id| BackupCommand::Create { id, passphrase })
    }

    pub fn start_setup_key(&self) -> Result<u64, BackupWorkerError> {
        self.start(|id| BackupCommand::SetupKey { id })
    }

    pub fn start_restore(
        &self,
        file_name: String,
        credentials: BackupCredentials,
        previous_settings: AppSettings,
        was_recording: bool,
    ) -> Result<u64, BackupWorkerError> {
        self.start(|id| BackupCommand::Restore {
            id,
            file_name,
            credentials,
            previous_settings,
            was_recording,
        })
    }

    pub fn settings_state(&self) -> Arc<Mutex<AppSettings>> {
        Arc::clone(&self.settings)
    }

    pub fn recording_state(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.recording)
    }

    pub fn status(&self, id: u64) -> Option<BackupJobStatus> {
        let state = self.lock_state();
        state
            .jobs
            .iter()
            .find_map(|(job_id, status)| (*job_id == id).then(|| status.clone()))
    }

    pub fn is_restore_running(&self) -> bool {
        self.lock_state().active_restore
    }

    pub fn list_backups(&self) -> Result<Vec<BackupInfo>, BackupError> {
        self.manager.list_backups()
    }

    pub fn delete_all_backups(&self) -> Result<BackupDeletionReport, BackupError> {
        self.manager.delete_all_backups()
    }

    pub fn is_busy(&self) -> bool {
        self.lock_state().active_job.is_some()
    }

    pub fn shutdown(&mut self) {
        {
            let mut state = self.lock_state();
            state.stopped = true;
        }
        let _ = self.sender.send(BackupCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn start(
        &self,
        create_command: impl FnOnce(u64) -> BackupCommand,
    ) -> Result<u64, BackupWorkerError> {
        let mut state = self.lock_state();
        if state.stopped {
            return Err(BackupWorkerError::Stopped);
        }
        if state.active_job.is_some() {
            return Err(BackupWorkerError::Busy);
        }
        let id = state
            .next_id
            .checked_add(1)
            .ok_or(BackupWorkerError::IdOverflow)?;
        let command = create_command(id);
        let is_restore = matches!(&command, BackupCommand::Restore { .. });
        state.next_id = id;
        state.active_job = Some(id);
        state.active_restore = is_restore;
        record_job(&mut state, id, BackupJobStatus::Running);
        match self.sender.try_send(command) {
            Ok(()) => Ok(id),
            Err(TrySendError::Full(_)) => {
                state.active_job = None;
                state.active_restore = false;
                record_job(
                    &mut state,
                    id,
                    BackupJobStatus::Failed(ErrorCode::TemporarilyUnavailable),
                );
                Err(BackupWorkerError::Busy)
            }
            Err(TrySendError::Disconnected(_)) => {
                state.active_job = None;
                state.active_restore = false;
                state.stopped = true;
                Err(BackupWorkerError::Stopped)
            }
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, BackupWorkerState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for BackupWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn backup_loop(
    context: BackupWorkerContext,
    receiver: Receiver<BackupCommand>,
    state: Arc<Mutex<BackupWorkerState>>,
) {
    let BackupWorkerContext {
        manager,
        history,
        config_directory,
        settings: settings_state,
        recording: recording_state,
        clipboard,
        maintenance,
    } = context;
    while let Ok(command) = receiver.recv() {
        let (id, result) = match command {
            BackupCommand::Create { id, passphrase } => {
                let result = SettingsStore::open(&config_directory)
                    .map_err(|error| BackupError::Settings(error.to_string()))
                    .and_then(|settings| manager.create(&history, &settings, passphrase));
                (id, result.map(BackupJobStatus::BackupCreated))
            }
            BackupCommand::SetupKey { id } => (
                id,
                manager
                    .setup_key()
                    .map(|()| BackupJobStatus::KeySetupComplete),
            ),
            BackupCommand::Restore {
                id,
                file_name,
                credentials,
                previous_settings,
                was_recording,
            } => {
                let result = SettingsStore::open(&config_directory)
                    .map_err(|error| BackupError::Settings(error.to_string()))
                    .and_then(|settings| {
                        manager.restore(&file_name, credentials, &history, &settings)
                    });
                match result {
                    Ok(mut report) => {
                        maintenance.set_enabled(report.settings.automatic_cleaning);
                        let exclusions_applied = clipboard
                            .send(
                                crate::clipboard::x11::ClipboardCommand::SetExcludedApplications(
                                    report.settings.excluded_applications.clone(),
                                ),
                            )
                            .is_ok();
                        let resumed = if report.settings.recording_enabled && exclusions_applied {
                            clipboard.resume_and_wait(Duration::from_secs(3)).is_ok()
                        } else {
                            !report.settings.recording_enabled && exclusions_applied
                        };
                        report.runtime_controls_applied = exclusions_applied && resumed;
                        if let Ok(mut settings) = settings_state.lock() {
                            *settings = report.settings.clone();
                        }
                        recording_state.store(
                            report.settings.recording_enabled && resumed,
                            Ordering::Release,
                        );
                        (id, Ok(BackupJobStatus::Restored(report)))
                    }
                    Err(error) => {
                        maintenance.set_enabled(previous_settings.automatic_cleaning);
                        let resumed = if was_recording {
                            clipboard.resume_and_wait(Duration::from_secs(3)).is_ok()
                        } else {
                            true
                        };
                        recording_state.store(was_recording && resumed, Ordering::Release);
                        if let Ok(mut settings) = settings_state.lock() {
                            *settings = previous_settings;
                        }
                        (id, Err(error))
                    }
                }
            }
            BackupCommand::Shutdown => break,
        };
        let status =
            result.unwrap_or_else(|error| BackupJobStatus::Failed(map_backup_error(error)));
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.active_job == Some(id) {
            state.active_job = None;
            state.active_restore = false;
        }
        record_job(&mut state, id, status);
    }
}

fn record_job(state: &mut BackupWorkerState, id: u64, status: BackupJobStatus) {
    if let Some((_, existing)) = state.jobs.iter_mut().find(|(job_id, _)| *job_id == id) {
        *existing = status;
        return;
    }
    state.jobs.push_back((id, status));
    while state.jobs.len() > MAX_BACKUP_JOB_HISTORY {
        state.jobs.pop_front();
    }
}

fn map_backup_error(error: BackupError) -> ErrorCode {
    match error {
        BackupError::KeyStore(_) => ErrorCode::SecureSetupRequired,
        BackupError::WeakPassphrase => ErrorCode::InvalidRequest,
        BackupError::SnapshotTooLarge { .. } => ErrorCode::CapacityBlocked,
        _ => ErrorCode::BackupFailed,
    }
}
