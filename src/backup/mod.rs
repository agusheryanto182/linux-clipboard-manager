pub mod format;
pub mod keys;
pub mod manager;
pub mod portable;
pub mod restore;
pub mod worker;
pub mod writer;

pub use manager::{BackupDeletionReport, BackupInfo, BackupManager, BackupReceipt, RotationReport};
pub use restore::{BackupCredentials, RestoreReport};
pub use worker::{BackupJobStatus, BackupWorker};

use std::io;
use std::path::PathBuf;

use crate::history::HistoryClientError;

#[derive(Debug)]
pub enum BackupError {
    Io(io::Error),
    Age(String),
    Metadata(serde_json::Error),
    InvalidFormat,
    UnsupportedFormat(u16),
    UnsupportedSchema(i64),
    SnapshotTooLarge {
        bytes: u64,
        max: usize,
    },
    IntegrityMismatch,
    NotFound,
    RollbackFailed,
    WeakPassphrase,
    History(HistoryClientError),
    RestoreStage {
        stage: &'static str,
        source: Box<BackupError>,
    },
    Settings(String),
    UnsafeDirectory(PathBuf),
    TargetExists(PathBuf),
    KeyStore(String),
    TooManyFiles {
        max: usize,
    },
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("backup file operation failed"),
            Self::Age(_) => formatter.write_str("backup encryption or authentication failed"),
            Self::Metadata(_) => formatter.write_str("backup metadata is invalid"),
            Self::InvalidFormat => formatter.write_str("backup format is invalid"),
            Self::UnsupportedFormat(version) => {
                write!(formatter, "backup format version {version} is unsupported")
            }
            Self::UnsupportedSchema(version) => {
                write!(
                    formatter,
                    "backup database schema version {version} is unsupported"
                )
            }
            Self::SnapshotTooLarge { bytes, max } => {
                write!(
                    formatter,
                    "backup snapshot size {bytes} exceeds maximum {max} bytes"
                )
            }
            Self::IntegrityMismatch => formatter.write_str("backup integrity verification failed"),
            Self::NotFound => formatter.write_str("backup file was not found"),
            Self::RollbackFailed => {
                formatter.write_str("restore failed and rollback could not complete")
            }
            Self::WeakPassphrase => {
                formatter.write_str("manual backup passphrase must be at least 12 bytes")
            }
            Self::History(_) => formatter.write_str("cannot snapshot clipboard history"),
            Self::RestoreStage { stage, .. } => {
                write!(formatter, "backup restore failed during {stage}")
            }
            Self::Settings(_) => formatter.write_str("cannot serialize application settings"),
            Self::UnsafeDirectory(path) => {
                write!(
                    formatter,
                    "refusing unsafe backup directory: {}",
                    path.display()
                )
            }
            Self::TargetExists(path) => {
                write!(
                    formatter,
                    "refusing to overwrite existing backup: {}",
                    path.display()
                )
            }
            Self::KeyStore(_) => formatter.write_str("secure backup key store operation failed"),
            Self::TooManyFiles { max } => {
                write!(formatter, "backup directory scan exceeded {max} entries")
            }
        }
    }
}

impl std::error::Error for BackupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::History(error) => Some(error),
            Self::RestoreStage { source, .. } => Some(source.as_ref()),
            Self::Metadata(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for BackupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
