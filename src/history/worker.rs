use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::backup::portable::{PortableHistory, PortableImportReport};
use crate::clipboard::transfer::{CaptureEvent, CaptureQueueError, CaptureSink};
use crate::maintenance::cleaner::MaintenanceReport;
use crate::maintenance::limits::Limits;

use super::{EntrySummary, HistoryError, HistoryStore};

const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(300);

enum HistoryCommand {
    Capture(CaptureEvent),
    Page {
        offset: u32,
        limit: u16,
        reply: SyncSender<Result<Vec<EntrySummary>, HistoryError>>,
    },
    Search {
        query: String,
        offset: u32,
        limit: u16,
        reply: SyncSender<Result<Vec<EntrySummary>, HistoryError>>,
    },
    GetText {
        id: i64,
        reply: SyncSender<Result<Option<String>, HistoryError>>,
    },
    SetPinned {
        id: i64,
        pinned: bool,
        reply: SyncSender<Result<bool, HistoryError>>,
    },
    Delete {
        id: i64,
        reply: SyncSender<Result<bool, HistoryError>>,
    },
    UpdateLimits {
        limits: Limits,
        reply: SyncSender<Result<(), HistoryError>>,
    },
    Clean {
        now_ms: i64,
        dry_run: bool,
        reply: SyncSender<Result<MaintenanceReport, HistoryError>>,
    },
    Storage {
        reply: SyncSender<Result<super::StorageUsage, HistoryError>>,
    },
    Snapshot {
        reply: SyncSender<Result<Vec<u8>, HistoryError>>,
    },
    RestoreSnapshot {
        database: Vec<u8>,
        limits: Limits,
        reply: SyncSender<Result<u64, HistoryError>>,
    },
    ExportPortable {
        exported_at: i64,
        reply: SyncSender<Result<PortableHistory, HistoryError>>,
    },
    ImportPortable {
        portable: PortableHistory,
        reply: SyncSender<Result<PortableImportReport, HistoryError>>,
    },
    ClearUnpinned {
        reply: SyncSender<Result<u64, HistoryError>>,
    },
    ClearAll {
        reply: SyncSender<Result<u64, HistoryError>>,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct HistoryClient {
    sender: SyncSender<HistoryCommand>,
}

#[derive(Debug)]
pub enum HistoryWorkerError {
    InvalidQueueCapacity,
    Io(io::Error),
}

impl std::fmt::Display for HistoryWorkerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidQueueCapacity => {
                formatter.write_str("history queue capacity must be positive")
            }
            Self::Io(_) => formatter.write_str("cannot start history worker"),
        }
    }
}

impl std::error::Error for HistoryWorkerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::InvalidQueueCapacity => None,
        }
    }
}

impl From<io::Error> for HistoryWorkerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub enum HistoryClientError {
    QueueFull,
    Stopped,
    Timeout,
    History(HistoryError),
}

impl std::fmt::Display for HistoryClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QueueFull => formatter.write_str("history worker queue is full"),
            Self::Stopped => formatter.write_str("history worker has stopped"),
            Self::Timeout => formatter.write_str("history worker did not answer in time"),
            Self::History(error) => write!(formatter, "history request failed: {error}"),
        }
    }
}

impl std::error::Error for HistoryClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::History(error) => Some(error),
            _ => None,
        }
    }
}

impl HistoryClient {
    pub fn spawn(
        store: HistoryStore,
        queue_capacity: usize,
    ) -> Result<(Self, JoinHandle<()>), HistoryWorkerError> {
        if queue_capacity == 0 {
            return Err(HistoryWorkerError::InvalidQueueCapacity);
        }
        let (sender, receiver) = mpsc::sync_channel(queue_capacity);
        let worker = thread::Builder::new()
            .name("clipboard-history".to_owned())
            .spawn(move || worker_loop(store, receiver))?;
        Ok((Self { sender }, worker))
    }

    pub fn try_capture(&self, event: CaptureEvent) -> Result<(), CaptureQueueError> {
        self.try_send_capture(event)
    }

    pub fn page(&self, offset: u32, limit: u16) -> Result<Vec<EntrySummary>, HistoryClientError> {
        self.request(|reply| HistoryCommand::Page {
            offset,
            limit,
            reply,
        })
    }

    pub fn search(
        &self,
        query: String,
        offset: u32,
        limit: u16,
    ) -> Result<Vec<EntrySummary>, HistoryClientError> {
        self.request(|reply| HistoryCommand::Search {
            query,
            offset,
            limit,
            reply,
        })
    }

    pub fn get_text(&self, id: i64) -> Result<Option<String>, HistoryClientError> {
        self.request(|reply| HistoryCommand::GetText { id, reply })
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<bool, HistoryClientError> {
        self.request(|reply| HistoryCommand::SetPinned { id, pinned, reply })
    }

    pub fn delete(&self, id: i64) -> Result<bool, HistoryClientError> {
        self.request(|reply| HistoryCommand::Delete { id, reply })
    }

    pub fn update_limits(&self, limits: Limits) -> Result<(), HistoryClientError> {
        self.request(|reply| HistoryCommand::UpdateLimits { limits, reply })
    }

    pub fn clean(&self, dry_run: bool) -> Result<MaintenanceReport, HistoryClientError> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        self.request(|reply| HistoryCommand::Clean {
            now_ms,
            dry_run,
            reply,
        })
    }

    pub fn storage_usage(&self) -> Result<super::StorageUsage, HistoryClientError> {
        self.request(|reply| HistoryCommand::Storage { reply })
    }

    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, HistoryClientError> {
        self.request_with_timeout(|reply| HistoryCommand::Snapshot { reply }, SNAPSHOT_TIMEOUT)
    }

    pub fn restore_snapshot(
        &self,
        database: Vec<u8>,
        limits: Limits,
    ) -> Result<u64, HistoryClientError> {
        self.request_with_timeout(
            |reply| HistoryCommand::RestoreSnapshot {
                database,
                limits,
                reply,
            },
            SNAPSHOT_TIMEOUT,
        )
    }

    pub fn export_portable_history(
        &self,
        exported_at: i64,
    ) -> Result<PortableHistory, HistoryClientError> {
        self.request_with_timeout(
            |reply| HistoryCommand::ExportPortable { exported_at, reply },
            SNAPSHOT_TIMEOUT,
        )
    }

    pub fn import_portable_history(
        &self,
        portable: PortableHistory,
    ) -> Result<PortableImportReport, HistoryClientError> {
        self.request_with_timeout(
            |reply| HistoryCommand::ImportPortable { portable, reply },
            SNAPSHOT_TIMEOUT,
        )
    }

    pub fn clear_unpinned(&self) -> Result<u64, HistoryClientError> {
        self.request_with_timeout(
            |reply| HistoryCommand::ClearUnpinned { reply },
            SNAPSHOT_TIMEOUT,
        )
    }

    pub fn clear_all(&self) -> Result<u64, HistoryClientError> {
        self.request_with_timeout(|reply| HistoryCommand::ClearAll { reply }, SNAPSHOT_TIMEOUT)
    }

    pub fn last_maintenance_at(&self) -> Result<Option<i64>, HistoryClientError> {
        Ok(self.storage_usage()?.last_maintenance_at)
    }

    pub fn shutdown(&self) -> Result<(), HistoryClientError> {
        self.sender
            .send(HistoryCommand::Shutdown)
            .map_err(|_| HistoryClientError::Stopped)
    }

    fn request<T>(
        &self,
        make_command: impl FnOnce(SyncSender<Result<T, HistoryError>>) -> HistoryCommand,
    ) -> Result<T, HistoryClientError> {
        self.request_with_timeout(make_command, QUERY_TIMEOUT)
    }

    fn request_with_timeout<T>(
        &self,
        make_command: impl FnOnce(SyncSender<Result<T, HistoryError>>) -> HistoryCommand,
        timeout: Duration,
    ) -> Result<T, HistoryClientError> {
        let (reply, response) = mpsc::sync_channel(1);
        self.sender
            .try_send(make_command(reply))
            .map_err(map_send_error)?;
        response
            .recv_timeout(timeout)
            .map_err(map_receive_error)?
            .map_err(HistoryClientError::History)
    }
}

impl CaptureSink for HistoryClient {
    fn try_send_capture(&self, event: CaptureEvent) -> Result<(), CaptureQueueError> {
        self.sender
            .try_send(HistoryCommand::Capture(event))
            .map_err(|error| match error {
                TrySendError::Full(_) => CaptureQueueError::Full,
                TrySendError::Disconnected(_) => CaptureQueueError::Disconnected,
            })
    }
}

fn worker_loop(mut store: HistoryStore, receiver: Receiver<HistoryCommand>) {
    while let Ok(command) = receiver.recv() {
        match command {
            HistoryCommand::Capture(event) => {
                if let Err(error) = store.save_text(&event.text, event.observed_at) {
                    eprintln!("clipboardd: history rejected a capture: {error}");
                }
            }
            HistoryCommand::Page {
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send(store.page(offset, limit));
            }
            HistoryCommand::Search {
                query,
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send(store.search(&query, offset, limit));
            }
            HistoryCommand::GetText { id, reply } => {
                let _ = reply.send(store.get_text(id));
            }
            HistoryCommand::SetPinned { id, pinned, reply } => {
                let _ = reply.send(store.set_pinned(id, pinned));
            }
            HistoryCommand::Delete { id, reply } => {
                let _ = reply.send(store.delete(id));
            }
            HistoryCommand::UpdateLimits { limits, reply } => {
                let _ = reply.send(store.update_limits(limits));
            }
            HistoryCommand::Clean {
                now_ms,
                dry_run,
                reply,
            } => {
                let _ = reply.send(store.clean(now_ms, dry_run));
            }
            HistoryCommand::Storage { reply } => {
                let _ = reply.send(store.storage_usage());
            }
            HistoryCommand::Snapshot { reply } => {
                let _ = reply.send(store.snapshot_bytes());
            }
            HistoryCommand::RestoreSnapshot {
                database,
                limits,
                reply,
            } => {
                let _ = reply.send(store.restore_snapshot(&database, limits));
            }
            HistoryCommand::ExportPortable { exported_at, reply } => {
                let _ = reply.send(store.export_portable_history(exported_at));
            }
            HistoryCommand::ImportPortable { portable, reply } => {
                let _ = reply.send(store.import_portable_history(&portable));
            }
            HistoryCommand::ClearUnpinned { reply } => {
                let _ = reply.send(store.clear_unpinned());
            }
            HistoryCommand::ClearAll { reply } => {
                let _ = reply.send(store.clear_all());
            }
            HistoryCommand::Shutdown => break,
        }
    }
}

fn map_send_error<T>(error: TrySendError<T>) -> HistoryClientError {
    match error {
        TrySendError::Full(_) => HistoryClientError::QueueFull,
        TrySendError::Disconnected(_) => HistoryClientError::Stopped,
    }
}

fn map_receive_error(error: mpsc::RecvTimeoutError) -> HistoryClientError {
    match error {
        mpsc::RecvTimeoutError::Timeout => HistoryClientError::Timeout,
        mpsc::RecvTimeoutError::Disconnected => HistoryClientError::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;

    use tempfile::tempdir;

    use crate::clipboard::transfer::{CaptureEvent, CaptureQueueError, CaptureSink};

    use super::HistoryClient;

    #[test]
    fn bounded_queue_reports_overload() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let client = HistoryClient { sender };
        let event = || CaptureEvent {
            owner: 1,
            observed_at: 1,
            generation: 1,
            text: "synthetic bounded queue item".to_owned(),
        };

        assert_eq!(client.try_send_capture(event()), Ok(()));
        assert_eq!(
            client.try_send_capture(event()),
            Err(CaptureQueueError::Full)
        );
    }

    #[test]
    fn worker_shutdown_drains_prior_capture() {
        let directory = tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let store =
            crate::history::HistoryStore::open(&directory.path().join("history.db")).unwrap();
        let (client, worker) = HistoryClient::spawn(store, 2).unwrap();
        client
            .try_send_capture(CaptureEvent {
                owner: 1,
                observed_at: 1,
                generation: 1,
                text: "synthetic shutdown item".to_owned(),
            })
            .unwrap();
        client.shutdown().unwrap();
        worker.join().unwrap();
    }
}
