use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use crate::history::EntrySummary;
use crate::ipc::client::request;
use crate::ipc::protocol::{PROTOCOL_VERSION, Request, RequestEnvelope, Response};
use crate::maintenance::limits::{MAX_PAGE_SIZE, MAX_SEARCH_QUERY_BYTES};

use super::results::UiResult;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiQuery {
    pub generation: u64,
    pub query: String,
    pub offset: u32,
    pub limit: u16,
}

#[derive(Debug, Eq, PartialEq)]
pub enum GuiWorkerError {
    InvalidPageSize { requested: u16, max: u16 },
    SearchQueryTooLarge { bytes: usize, max: usize },
    Stopped,
    GenerationOverflow,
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
            Self::GenerationOverflow => formatter.write_str("history search generation overflowed"),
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

    fn take(&self) -> Option<UiQuery> {
        let mut state = self.lock_state();
        loop {
            if state.stopped {
                return None;
            }
            if let Some(query) = state.pending.take() {
                return Some(query);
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
    while let Some(query) = mailbox.take() {
        let result = execute_query(&socket_path, &query);
        let mut slot = result_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(UiResult {
            generation: query.generation,
            entries: result,
        });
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
