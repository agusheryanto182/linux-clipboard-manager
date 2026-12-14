use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use crate::clipboard::x11::ClipboardBackend;
use crate::clipboard::x11::{ClipboardCommand, ClipboardControl};
use crate::config::paths::{ensure_data_directory, resolve_data_directory};
use crate::history::{HistoryClient, HistoryClientError, HistoryError, HistoryStore};
use crate::ipc::protocol::{CaptureState, DaemonStatus, ErrorCode, Request, Response};
use crate::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, runtime_socket_path,
    serve_with_handler,
};

pub struct DaemonService {
    history: HistoryClient,
    clipboard: ClipboardControl,
    started_at: Instant,
    recording: bool,
}

impl DaemonService {
    pub fn new(history: HistoryClient, clipboard: ClipboardControl, started_at: Instant) -> Self {
        Self {
            history,
            clipboard,
            started_at,
            recording: true,
        }
    }

    pub fn handle_request(&mut self, request: Request) -> Result<Response, ServerError> {
        let response = match request {
            Request::Ping => Response::Pong,
            Request::Status => Response::Status(DaemonStatus {
                daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
                uptime_seconds: self.started_at.elapsed().as_secs(),
                capture: if self.recording {
                    CaptureState::Recording
                } else {
                    CaptureState::Paused
                },
            }),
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
                    self.recording = false;
                    Response::Ack
                }
                Err(_) => Response::Error(ErrorCode::TemporarilyUnavailable),
            },
            Request::Resume => match self.clipboard.send(ClipboardCommand::Resume) {
                Ok(()) => {
                    self.recording = true;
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
            Request::Shutdown => Response::Error(ErrorCode::InvalidRequest),
        };
        Ok(response)
    }
}

fn map_history_error(error: HistoryClientError) -> ErrorCode {
    match error {
        HistoryClientError::QueueFull
        | HistoryClientError::Stopped
        | HistoryClientError::Timeout => ErrorCode::TemporarilyUnavailable,
        HistoryClientError::History(error) => match error {
            HistoryError::PinnedCapacityExceeded
            | HistoryError::ItemExceedsHistoryBudget { .. } => ErrorCode::CapacityBlocked,
            HistoryError::EntryTooLarge { .. }
            | HistoryError::EmptyText
            | HistoryError::InvalidLimits
            | HistoryError::SearchQueryTooLarge { .. }
            | HistoryError::ResultLimitExceeded { .. } => ErrorCode::InvalidRequest,
            HistoryError::Sqlite(_)
            | HistoryError::Io(_)
            | HistoryError::UnsafePath(_)
            | HistoryError::JournalModeUnavailable
            | HistoryError::UnsupportedSchema(_) => ErrorCode::TemporarilyUnavailable,
        },
    }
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
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_directory = resolve_data_directory(xdg_data_home.as_deref(), home.as_deref())?;
    run_with_paths(runtime_root, &data_directory, selection_name)
}

pub fn run_with_paths(
    runtime_root: &Path,
    data_directory: &Path,
    selection_name: &str,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime_directory = ensure_runtime_directory(runtime_root)?;
    let data_directory = ensure_data_directory(data_directory)?;
    let socket_path = runtime_directory.join("daemon.sock");
    let store = HistoryStore::open(&data_directory.join("history.db"))?;
    let (history, history_worker) = HistoryClient::spawn(store, 64)?;

    let (backend, clipboard) = match ClipboardBackend::connect_with_selection(None, selection_name)
    {
        Ok(backend) => backend,
        Err(error) => {
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error);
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
            let _ = history.shutdown();
            let _ = history_worker.join();
            return Err(error.into());
        }
    };
    let started_at = Instant::now();
    let mut service = DaemonService::new(history.clone(), clipboard, started_at);
    let server_result = serve_with_handler(listener, &socket_path, |request| {
        service.handle_request(request)
    });

    let backend_shutdown_result = shutdown_control.shutdown();
    let backend_result = match backend_thread.join() {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::other("clipboard X11 thread panicked").into()),
    };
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
