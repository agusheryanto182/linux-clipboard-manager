//! Versioned framing and message types for the local daemon protocol.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use zeroize::Zeroize;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_FRAME_SIZE: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub protocol_version: u16,
    pub request: Request,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IpcSecret(zeroize::Zeroizing<String>);

impl IpcSecret {
    pub fn new(value: String) -> Self {
        Self(zeroize::Zeroizing::new(value))
    }

    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for IpcSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("IpcSecret([REDACTED])")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Ping,
    Status,
    Shutdown,
    Page {
        offset: u32,
        limit: u16,
    },
    Search {
        query: String,
        offset: u32,
        limit: u16,
    },
    GetText {
        id: i64,
    },
    Restore {
        id: i64,
    },
    Pause,
    Resume,
    Pin {
        id: i64,
        pinned: bool,
    },
    Delete {
        id: i64,
    },
    GetSettings,
    UpdateSettings {
        settings: crate::config::settings::AppSettings,
    },
    Clean {
        dry_run: bool,
    },
    Storage,
    SetupBackupKey,
    CreateBackup {
        passphrase: Option<IpcSecret>,
    },
    BackupStatus {
        job_id: u64,
    },
    RestoreBackup {
        file_name: String,
        passphrase: Option<IpcSecret>,
        confirmed: bool,
    },
    ListBackups,
    ExportPortable {
        path: String,
        confirmed: bool,
    },
    ImportPortable {
        path: String,
    },
    ClearUnpinned,
    ClearAllData {
        confirmed: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseEnvelope {
    pub protocol_version: u16,
    pub response: Response,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Response {
    Pong,
    Status(DaemonStatus),
    Entries(Vec<crate::history::EntrySummary>),
    Text(Option<String>),
    Ack,
    Changed(bool),
    Settings(crate::config::settings::AppSettings),
    Maintenance(crate::maintenance::cleaner::MaintenanceReport),
    Storage(crate::maintenance::limits::StorageUsage),
    BackupStarted {
        job_id: u64,
    },
    BackupStatus {
        job_id: u64,
        status: crate::backup::worker::BackupJobStatus,
    },
    Backups(Vec<crate::backup::BackupInfo>),
    PortableExported {
        bytes: u64,
    },
    PortableImported(crate::backup::portable::PortableImportReport),
    HistoryCleared {
        removed: u64,
    },
    DataDeleted {
        history_removed: u64,
        backups_removed: u32,
        backups_remaining: u32,
        recording_paused: bool,
    },
    Error(ErrorCode),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonStatus {
    pub daemon_version: String,
    pub uptime_seconds: u64,
    pub capture: CaptureState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Unavailable,
    Paused,
    Recording,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    TemporarilyUnavailable,
    NotFound,
    CapacityBlocked,
    SecureSetupRequired,
    UnsupportedFeature,
    BackupFailed,
}

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    Empty,
    TooLarge { received: usize, max: usize },
    Truncated,
    MalformedJson,
    Serialization,
}

struct CappedJsonBuffer {
    bytes: Vec<u8>,
    overflow_size: Option<usize>,
}

impl Drop for CappedJsonBuffer {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl CappedJsonBuffer {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            overflow_size: None,
        }
    }
}

impl Write for CappedJsonBuffer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let Some(new_length) = self.bytes.len().checked_add(buffer.len()) else {
            self.overflow_size = Some(usize::MAX);
            return Err(io::Error::other("IPC frame size overflow"));
        };
        if new_length > MAX_FRAME_SIZE {
            self.overflow_size = Some(new_length);
            return Err(io::Error::other("IPC frame exceeds size limit"));
        }
        self.bytes.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("IPC frame I/O failed"),
            Self::Empty => formatter.write_str("IPC frame is empty"),
            Self::TooLarge { received, max } => {
                write!(formatter, "IPC frame size {received} exceeds maximum {max}")
            }
            Self::Truncated => formatter.write_str("IPC frame is truncated"),
            Self::MalformedJson => formatter.write_str("IPC frame is not valid JSON"),
            Self::Serialization => formatter.write_str("IPC message could not be serialized"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    UnsupportedVersion { received: u16, supported: u16 },
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion {
                received,
                supported,
            } => write!(
                formatter,
                "IPC protocol version {received} is unsupported (server supports {supported})"
            ),
        }
    }
}

impl std::error::Error for ProtocolError {}

pub fn validate_protocol_version(version: u16) -> Result<(), ProtocolError> {
    if version == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ProtocolError::UnsupportedVersion {
            received: version,
            supported: PROTOCOL_VERSION,
        })
    }
}

pub fn read_frame<R, T>(reader: &mut R) -> Result<T, FrameError>
where
    R: Read,
    T: DeserializeOwned,
{
    let mut length_bytes = [0; 4];
    reader
        .read_exact(&mut length_bytes)
        .map_err(map_read_error)?;
    let length = u32::from_be_bytes(length_bytes) as usize;
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > MAX_FRAME_SIZE {
        return Err(FrameError::TooLarge {
            received: length,
            max: MAX_FRAME_SIZE,
        });
    }

    let mut body = vec![0; length];
    if let Err(error) = reader.read_exact(&mut body) {
        body.zeroize();
        return Err(map_read_error(error));
    }
    let parsed = serde_json::from_slice(&body).map_err(|_| FrameError::MalformedJson);
    body.zeroize();
    parsed
}

pub fn write_frame<W, T>(writer: &mut W, message: &T) -> Result<(), FrameError>
where
    W: Write,
    T: Serialize,
{
    let mut body = CappedJsonBuffer::new();
    if serde_json::to_writer(&mut body, message).is_err() {
        if let Some(received) = body.overflow_size {
            return Err(FrameError::TooLarge {
                received,
                max: MAX_FRAME_SIZE,
            });
        }
        return Err(FrameError::Serialization);
    }
    if body.bytes.is_empty() {
        return Err(FrameError::Empty);
    }

    writer
        .write_all(&(body.bytes.len() as u32).to_be_bytes())
        .map_err(FrameError::Io)?;
    writer.write_all(&body.bytes).map_err(FrameError::Io)?;
    writer.flush().map_err(FrameError::Io)
}

fn map_read_error(error: io::Error) -> FrameError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        FrameError::Truncated
    } else {
        FrameError::Io(error)
    }
}
