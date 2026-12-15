pub mod migrations;
pub mod model;
pub mod store;
pub mod worker;

use std::io;
use std::path::PathBuf;

pub use crate::maintenance::limits::StorageUsage;
pub use model::{Entry, EntrySummary, MAX_ENTRY_BYTES, SaveOutcome};
pub use store::HistoryStore;
pub use worker::{HistoryClient, HistoryClientError, HistoryWorkerError};

#[derive(Debug)]
pub enum HistoryError {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    UnsafePath(PathBuf),
    JournalModeUnavailable,
    EmptyText,
    EntryTooLarge {
        bytes: usize,
        max: usize,
    },
    ItemExceedsHistoryBudget {
        bytes: usize,
        max: u64,
    },
    InvalidLimits,
    PinnedCapacityExceeded,
    SearchQueryTooLarge {
        bytes: usize,
        max: usize,
    },
    UnsupportedSchema(i64),
    ResultLimitExceeded {
        limit: u16,
        max: u16,
    },
    SnapshotTooLarge {
        bytes: u64,
        max: usize,
    },
    InvalidSnapshot,
    InvalidPortableData,
    RestoreSqlite {
        stage: &'static str,
        source: rusqlite::Error,
    },
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(_) => formatter.write_str("clipboard history database operation failed"),
            Self::Io(_) => formatter.write_str("clipboard history file operation failed"),
            Self::UnsafePath(path) => {
                write!(
                    formatter,
                    "refusing unsafe clipboard history path: {}",
                    path.display()
                )
            }
            Self::JournalModeUnavailable => {
                formatter.write_str("SQLite could not enable the required WAL journal mode")
            }
            Self::EmptyText => formatter.write_str("empty clipboard text is not stored"),
            Self::EntryTooLarge { bytes, max } => {
                write!(
                    formatter,
                    "clipboard item size {bytes} exceeds maximum {max} bytes"
                )
            }
            Self::ItemExceedsHistoryBudget { bytes, max } => write!(
                formatter,
                "clipboard item size {bytes} exceeds history byte budget {max}"
            ),
            Self::InvalidLimits => formatter.write_str("history limits are invalid"),
            Self::PinnedCapacityExceeded => formatter.write_str(
                "pinned history entries prevent meeting the configured limit; unpin or delete entries",
            ),
            Self::SearchQueryTooLarge { bytes, max } => {
                write!(formatter, "search query size {bytes} exceeds maximum {max} bytes")
            }
            Self::UnsupportedSchema(version) => {
                write!(
                    formatter,
                    "clipboard history schema version {version} is unsupported"
                )
            }
            Self::ResultLimitExceeded { limit, max } => {
                write!(formatter, "history page size {limit} exceeds maximum {max}")
            }
            Self::SnapshotTooLarge { bytes, max } => {
                write!(formatter, "history snapshot size {bytes} exceeds maximum {max} bytes")
            }
            Self::InvalidSnapshot => formatter.write_str("history snapshot is invalid"),
            Self::InvalidPortableData => formatter.write_str("portable history data is invalid"),
            Self::RestoreSqlite { stage, .. } => {
                write!(formatter, "history restore failed during {stage}")
            }
        }
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::RestoreSqlite { source, .. } => Some(source),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for HistoryError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<io::Error> for HistoryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
