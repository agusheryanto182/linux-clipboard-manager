use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use crate::backup::{BackupInfo, BackupJobStatus};
use crate::config::settings::AppSettings;
use crate::history::EntrySummary;
use crate::ipc::client::request;
use crate::ipc::protocol::{
    CaptureState, IpcSecret, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use crate::maintenance::limits::{MAX_PAGE_SIZE, MAX_SEARCH_QUERY_BYTES};

use super::results::UiResult;

pub const MAX_PENDING_ACTIONS: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiQuery {
    pub generation: u64,
    pub query: String,
    pub offset: u32,
    pub limit: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UiAction {
    GetText {
        id: i64,
    },
    Restore {
        id: i64,
    },
    Pin {
        id: i64,
        pinned: bool,
    },
    Delete {
        id: i64,
    },
    Pause,
    Resume,
    Status,
    GetSettings,
    UpdateSettings {
        settings: AppSettings,
    },
    ListBackups,
    RestoreBackup {
        file_name: String,
        passphrase: Option<IpcSecret>,
    },
    BackupStatus {
        job_id: u64,
    },
    DeleteAllData,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UiActionResponse {
    Ack,
    Text(Option<String>),
    Changed(bool),
    Recording(CaptureState),
    Settings(AppSettings),
    Backups(Vec<BackupInfo>),
    BackupStarted {
        job_id: u64,
    },
    BackupStatus {
        job_id: u64,
        status: BackupJobStatus,
    },
    DataDeleted {
        history_removed: u64,
        backups_removed: u32,
        backups_remaining: u32,
        recording_paused: bool,
    },
}

struct ActionJob {
    action: UiAction,
    reply: SyncSender<Result<UiActionResponse, String>>,
}

enum WorkerRequest {
    Query(UiQuery),
    Action(ActionJob),
}

pub struct UiActionTicket {
    pub id: u64,
    pub action: UiAction,
    receiver: Receiver<Result<UiActionResponse, String>>,
    mailbox: Arc<LatestQueryMailbox>,
    completed: bool,
}

impl UiActionTicket {
    pub fn try_take_result(&mut self) -> Option<Result<UiActionResponse, String>> {
        let result = match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("history worker stopped".to_owned())),
        };
        if result.is_some() && !self.completed {
            self.completed = true;
            self.mailbox.finish_action();
        }
        result
    }
}

impl Drop for UiActionTicket {
    fn drop(&mut self) {
        if !self.completed {
            self.mailbox.finish_action();
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum GuiWorkerError {
    InvalidPageSize { requested: u16, max: u16 },
    SearchQueryTooLarge { bytes: usize, max: usize },
    Stopped,
    ActionQueueFull { max: usize },
    GenerationOverflow,
    Daemon(String),
    StartFailed(String),
}

impl std::fmt::Display for GuiWorkerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPageSize { requested, max } => {
                write!(formatter, "page size {requested} exceeds the maximum {max}")
            }
            Self::SearchQueryTooLarge { bytes, max } => {
                write!(
                    formatter,
                    "search query size {bytes} exceeds the maximum {max} bytes"
                )
            }
            Self::Stopped => formatter.write_str("history search worker has stopped"),
            Self::ActionQueueFull { max } => {
                write!(formatter, "GUI action queue is full (maximum {max})")
            }
            Self::GenerationOverflow => formatter.write_str("history search generation overflowed"),
            Self::Daemon(error) => write!(formatter, "clipboard daemon request failed: {error}"),
            Self::StartFailed(error) => {
                write!(formatter, "cannot start history search worker: {error}")
            }
        }
    }
}

impl std::error::Error for GuiWorkerError {}

#[derive(Default)]
pub struct LatestQueryMailbox {
    state: Mutex<MailboxState>,
    wake: Condvar,
}

#[derive(Default)]
struct MailboxState {
    pending: Option<UiQuery>,
    actions: VecDeque<ActionJob>,
    outstanding_actions: usize,
    next_action_id: u64,
    stopped: bool,
}

impl LatestQueryMailbox {
    pub fn submit(&self, query: UiQuery) -> Result<(), GuiWorkerError> {
        let mut state = self.lock_state();
        if state.stopped {
            return Err(GuiWorkerError::Stopped);
        }
        state.pending = Some(query);
        self.wake.notify_one();
        Ok(())
    }

    pub fn try_take(&self) -> Option<UiQuery> {
        self.lock_state().pending.take()
    }

    pub fn submit_action(
        self: &Arc<Self>,
        action: UiAction,
    ) -> Result<UiActionTicket, GuiWorkerError> {
        let mut state = self.lock_state();
        if state.stopped {
            return Err(GuiWorkerError::Stopped);
        }
        if state.outstanding_actions >= MAX_PENDING_ACTIONS {
            return Err(GuiWorkerError::ActionQueueFull {
                max: MAX_PENDING_ACTIONS,
            });
        }
        let id = state
            .next_action_id
            .checked_add(1)
            .ok_or(GuiWorkerError::GenerationOverflow)?;
        state.next_action_id = id;
        let (reply, receiver) = mpsc::sync_channel(1);
        state.actions.push_back(ActionJob {
            action: action.clone(),
            reply,
        });
        state.outstanding_actions += 1;
        self.wake.notify_one();
        Ok(UiActionTicket {
            id,
            action,
            receiver,
            mailbox: Arc::clone(self),
            completed: false,
        })
    }

    fn finish_action(&self) {
        let mut state = self.lock_state();
        state.outstanding_actions = state.outstanding_actions.saturating_sub(1);
        self.wake.notify_all();
    }

    fn take(&self) -> Option<WorkerRequest> {
        let mut state = self.lock_state();
        loop {
            if state.stopped {
                return None;
            }
            if let Some(action) = state.actions.pop_front() {
                return Some(WorkerRequest::Action(action));
            }
            if let Some(query) = state.pending.take() {
                return Some(WorkerRequest::Query(query));
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn stop(&self) {
        let mut state = self.lock_state();
        state.stopped = true;
        state.pending = None;
        state.actions.clear();
        state.outstanding_actions = 0;
        self.wake.notify_all();
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, MailboxState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub fn request_for_query(
    query: String,
    offset: u32,
    limit: u16,
) -> Result<Request, GuiWorkerError> {
    if limit == 0 || limit > MAX_PAGE_SIZE {
        return Err(GuiWorkerError::InvalidPageSize {
            requested: limit,
            max: MAX_PAGE_SIZE,
        });
    }
    if query.len() > MAX_SEARCH_QUERY_BYTES {
        return Err(GuiWorkerError::SearchQueryTooLarge {
            bytes: query.len(),
            max: MAX_SEARCH_QUERY_BYTES,
        });
    }
    if query.is_empty() {
        Ok(Request::Page { offset, limit })
    } else {
        Ok(Request::Search {
            query,
            offset,
            limit,
        })
    }
}

pub struct GuiWorker {
    mailbox: Arc<LatestQueryMailbox>,
    result: Arc<Mutex<Option<UiResult>>>,
    next_generation: AtomicU64,
    thread: Option<JoinHandle<()>>,
}

impl GuiWorker {
    pub fn spawn(socket_path: PathBuf) -> Result<Self, GuiWorkerError> {
        let mailbox = Arc::new(LatestQueryMailbox::default());
        let result = Arc::new(Mutex::new(None));
        let worker_mailbox = Arc::clone(&mailbox);
        let worker_result = Arc::clone(&result);
        let thread = thread::Builder::new()
            .name("clipboard-ui-ipc".to_owned())
            .spawn(move || worker_loop(socket_path, worker_mailbox, worker_result))
            .map_err(|error| GuiWorkerError::StartFailed(error.to_string()))?;
        Ok(Self {
            mailbox,
            result,
            next_generation: AtomicU64::new(0),
            thread: Some(thread),
        })
    }

    pub fn submit_query(
        &self,
        query: String,
        offset: u32,
        limit: u16,
    ) -> Result<u64, GuiWorkerError> {
        let _ = request_for_query(query.clone(), offset, limit)?;
        let generation = self
            .next_generation
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map_err(|_| GuiWorkerError::GenerationOverflow)?
            + 1;
        self.mailbox.submit(UiQuery {
            generation,
            query,
            offset,
            limit,
        })?;
        Ok(generation)
    }

    pub fn submit_page(
        &self,
        generation: u64,
        query: String,
        offset: u32,
        limit: u16,
    ) -> Result<(), GuiWorkerError> {
        let _ = request_for_query(query.clone(), offset, limit)?;
        self.mailbox.submit(UiQuery {
            generation,
            query,
            offset,
            limit,
        })
    }

    pub fn submit_action(&self, action: UiAction) -> Result<UiActionTicket, GuiWorkerError> {
        self.mailbox.submit_action(action)
    }

    pub fn try_take_result(&self) -> Option<UiResult> {
        self.result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub fn shutdown(&mut self) {
        self.mailbox.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for GuiWorker {
    fn drop(&mut self) {
        self.mailbox.stop();
        drop(self.thread.take());
    }
}

fn worker_loop(
    socket_path: PathBuf,
    mailbox: Arc<LatestQueryMailbox>,
    result_slot: Arc<Mutex<Option<UiResult>>>,
) {
    while let Some(work) = mailbox.take() {
        match work {
            WorkerRequest::Query(query) => {
                let result = execute_query(&socket_path, &query);
                let mut slot = result_slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *slot = Some(UiResult {
                    generation: query.generation,
                    offset: query.offset,
                    limit: query.limit,
                    entries: result,
                });
            }
            WorkerRequest::Action(action) => {
                let result = execute_action(&socket_path, &action.action);
                let _ = action.reply.try_send(result);
            }
        }
    }
}

fn execute_query(socket_path: &Path, query: &UiQuery) -> Result<Vec<EntrySummary>, String> {
    let message = request_for_query(query.query.clone(), query.offset, query.limit)
        .map_err(|error| error.to_string())?;
    let response = request(
        socket_path,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: message,
        },
    )
    .map_err(|error| error.to_string())?;
    match response.response {
        Response::Entries(entries) => Ok(entries),
        Response::Error(code) => Err(format!("clipboard daemon error: {code:?}")),
        _ => Err("unexpected clipboard daemon response".to_owned()),
    }
}

fn execute_action(socket_path: &Path, action: &UiAction) -> Result<UiActionResponse, String> {
    let response = request(
        socket_path,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: request_for_action(action),
        },
    )
    .map_err(|error| error.to_string())?;
    match response.response {
        Response::Ack => Ok(UiActionResponse::Ack),
        Response::Text(text) => Ok(UiActionResponse::Text(text)),
        Response::Changed(changed) => Ok(UiActionResponse::Changed(changed)),
        Response::Status(status) => Ok(UiActionResponse::Recording(status.capture)),
        Response::Settings(settings) => Ok(UiActionResponse::Settings(settings)),
        Response::Backups(backups) => Ok(UiActionResponse::Backups(backups)),
        Response::BackupStarted { job_id } => Ok(UiActionResponse::BackupStarted { job_id }),
        Response::BackupStatus { job_id, status } => {
            Ok(UiActionResponse::BackupStatus { job_id, status })
        }
        Response::DataDeleted {
            history_removed,
            backups_removed,
            backups_remaining,
            recording_paused,
        } => Ok(UiActionResponse::DataDeleted {
            history_removed,
            backups_removed,
            backups_remaining,
            recording_paused,
        }),
        Response::Error(code) => Err(format!("clipboard daemon error: {code:?}")),
        Response::Entries(_)
        | Response::Maintenance(_)
        | Response::Storage(_)
        | Response::PortableExported { .. }
        | Response::PortableImported(_)
        | Response::HistoryCleared { .. }
        | Response::Pong => Err("unexpected clipboard daemon action response".to_owned()),
    }
}

fn request_for_action(action: &UiAction) -> Request {
    match action {
        UiAction::GetText { id } => Request::GetText { id: *id },
        UiAction::Restore { id } => Request::Restore { id: *id },
        UiAction::Pin { id, pinned } => Request::Pin {
            id: *id,
            pinned: *pinned,
        },
        UiAction::Delete { id } => Request::Delete { id: *id },
        UiAction::Pause => Request::Pause,
        UiAction::Resume => Request::Resume,
        UiAction::Status => Request::Status,
        UiAction::GetSettings => Request::GetSettings,
        UiAction::UpdateSettings { settings } => Request::UpdateSettings {
            settings: settings.clone(),
        },
        UiAction::ListBackups => Request::ListBackups,
        UiAction::RestoreBackup {
            file_name,
            passphrase,
        } => Request::RestoreBackup {
            file_name: file_name.clone(),
            passphrase: passphrase.clone(),
            confirmed: true,
        },
        UiAction::BackupStatus { job_id } => Request::BackupStatus { job_id: *job_id },
        UiAction::DeleteAllData => Request::ClearAllData { confirmed: true },
    }
}
