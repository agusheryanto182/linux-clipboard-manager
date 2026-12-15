use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::config::settings::SettingsStore;
use crate::history::HistoryClient;
use crate::ipc::protocol::ErrorCode;

use super::{BackupError, BackupInfo, BackupManager, BackupReceipt};

const MAX_BACKUP_JOB_HISTORY: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BackupJobStatus {
    Running,
    BackupCreated(BackupReceipt),
    KeySetupComplete,
    Failed(ErrorCode),
}

pub struct BackupWorker {
    manager: BackupManager,
    sender: SyncSender<BackupCommand>,
    state: Arc<Mutex<BackupWorkerState>>,
    worker: Option<JoinHandle<()>>,
}

struct BackupWorkerState {
    next_id: u64,
    active_job: Option<u64>,
    stopped: bool,
    jobs: VecDeque<(u64, BackupJobStatus)>,
}

enum BackupCommand {
    Create {
        id: u64,
        passphrase: Option<SecretString>,
    },
    SetupKey {
        id: u64,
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
    ) -> Result<Self, io::Error> {
        let worker_manager = manager.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(BackupWorkerState {
            next_id: 0,
            active_job: None,
            stopped: false,
            jobs: VecDeque::new(),
        }));
        let worker_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("clipboard-backup".to_owned())
            .spawn(move || {
                backup_loop(
                    worker_manager,
                    history,
                    config_directory,
                    receiver,
                    worker_state,
                )
            })?;
        Ok(Self {
            manager,
            sender,
            state,
            worker: Some(worker),
        })
    }

    pub fn start_create(&self, passphrase: Option<SecretString>) -> Result<u64, BackupWorkerError> {
        self.start(|id| BackupCommand::Create { id, passphrase })
    }

    pub fn start_setup_key(&self) -> Result<u64, BackupWorkerError> {
        self.start(|id| BackupCommand::SetupKey { id })
    }

    pub fn status(&self, id: u64) -> Option<BackupJobStatus> {
        let state = self.lock_state();
        state
            .jobs
            .iter()
            .find_map(|(job_id, status)| (*job_id == id).then(|| status.clone()))
    }

    pub fn list_backups(&self) -> Result<Vec<BackupInfo>, BackupError> {
        self.manager.list_backups()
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
        state.next_id = id;
        state.active_job = Some(id);
        record_job(&mut state, id, BackupJobStatus::Running);
        match self.sender.try_send(create_command(id)) {
            Ok(()) => Ok(id),
            Err(TrySendError::Full(_)) => {
                state.active_job = None;
                record_job(
                    &mut state,
                    id,
                    BackupJobStatus::Failed(ErrorCode::TemporarilyUnavailable),
                );
                Err(BackupWorkerError::Busy)
            }
            Err(TrySendError::Disconnected(_)) => {
                state.active_job = None;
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
    manager: BackupManager,
    history: HistoryClient,
    config_directory: PathBuf,
    receiver: Receiver<BackupCommand>,
    state: Arc<Mutex<BackupWorkerState>>,
) {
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
            BackupCommand::Shutdown => break,
        };
        let status =
            result.unwrap_or_else(|error| BackupJobStatus::Failed(map_backup_error(error)));
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.active_job == Some(id) {
            state.active_job = None;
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
