use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const PORTABLE_FORMAT_VERSION: u16 = 1;
pub const MAX_PORTABLE_JSON_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_PORTABLE_ENTRIES: usize = 10_000;
pub const MAX_PORTABLE_TEXT_BYTES: usize = 256 * 1024;
const MAX_TEMP_FILE_ATTEMPTS: usize = 16;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableEntry {
    pub original_id: i64,
    pub text: String,
    pub copied_at: i64,
    pub pinned: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableHistory {
    pub format_version: u16,
    pub exported_at: i64,
    pub entries: Vec<PortableEntry>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PortableImportReport {
    pub inserted: u64,
    pub duplicates: u64,
}

#[derive(Debug)]
pub enum PortableError {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid,
    UnsupportedVersion(u16),
    TooLarge { bytes: u64, max: usize },
    ConfirmationRequired,
    TargetExists(PathBuf),
    UnsafeFile(PathBuf),
}

impl PortableHistory {
    pub const MAX_JSON_BYTES: usize = MAX_PORTABLE_JSON_BYTES;
    pub fn from_entries(
        exported_at: i64,
        entries: Vec<PortableEntry>,
    ) -> Result<Self, PortableError> {
        let history = Self {
            format_version: PORTABLE_FORMAT_VERSION,
            exported_at,
            entries,
        };
        history.validate()?;
        Ok(history)
    }

    pub fn to_json(&self) -> Result<Vec<u8>, PortableError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(PortableError::Json)?;
        if bytes.len() > MAX_PORTABLE_JSON_BYTES {
            return Err(PortableError::TooLarge {
                bytes: bytes.len() as u64,
                max: MAX_PORTABLE_JSON_BYTES,
            });
        }
        Ok(bytes)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, PortableError> {
        if bytes.len() > MAX_PORTABLE_JSON_BYTES {
            return Err(PortableError::TooLarge {
                bytes: bytes.len() as u64,
                max: MAX_PORTABLE_JSON_BYTES,
            });
        }
        let history: Self = serde_json::from_slice(bytes).map_err(PortableError::Json)?;
        history.validate()?;
        Ok(history)
    }

    pub fn write_export(&self, path: &Path, confirmed: bool) -> Result<u64, PortableError> {
        if !confirmed {
            return Err(PortableError::ConfirmationRequired);
        }
        let parent = path
            .parent()
            .ok_or_else(|| PortableError::UnsafeFile(path.to_path_buf()))?;
        let parent_metadata = fs::symlink_metadata(parent)?;
        if !parent_metadata.file_type().is_dir() {
            return Err(PortableError::UnsafeFile(parent.to_path_buf()));
        }
        match fs::symlink_metadata(path) {
            Ok(_) => return Err(PortableError::TargetExists(path.to_path_buf())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(PortableError::Io(error)),
        }
        let contents = Zeroizing::new(self.to_json()?);
        let export_bytes = contents.len() as u64;
        let mut temporary = create_temp_file(parent)?;
        let file = temporary
            .file
            .take()
            .ok_or_else(|| PortableError::Io(io::Error::other("export temp file unavailable")))?;
        let mut file = file;
        file.write_all(&contents)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&temporary.path, path).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                PortableError::TargetExists(path.to_path_buf())
            } else {
                PortableError::Io(error)
            }
        })?;
        fs::File::open(parent)?.sync_all()?;
        Ok(export_bytes)
    }

    pub fn read_import(path: &Path) -> Result<Self, PortableError> {
        let metadata = fs::symlink_metadata(path)?;
        let process_uid = fs::metadata("/proc/self")?.uid();
        if !metadata.file_type().is_file() || metadata.uid() != process_uid || metadata.nlink() != 1
        {
            return Err(PortableError::UnsafeFile(path.to_path_buf()));
        }
        if metadata.len() > MAX_PORTABLE_JSON_BYTES as u64 {
            return Err(PortableError::TooLarge {
                bytes: metadata.len(),
                max: MAX_PORTABLE_JSON_BYTES,
            });
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(metadata.len() as usize));
        fs::File::open(path)?
            .take((MAX_PORTABLE_JSON_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::from_json(bytes.as_slice())
    }

    pub(crate) fn validate(&self) -> Result<(), PortableError> {
        if self.format_version != PORTABLE_FORMAT_VERSION {
            return Err(PortableError::UnsupportedVersion(self.format_version));
        }
        if self.exported_at < 0 || self.entries.len() > MAX_PORTABLE_ENTRIES {
            return Err(PortableError::Invalid);
        }
        let mut ids = HashSet::with_capacity(self.entries.len());
        let mut total_text_bytes = 0usize;
        for entry in &self.entries {
            if entry.original_id <= 0
                || entry.copied_at < 0
                || entry.text.is_empty()
                || entry.text.len() > MAX_PORTABLE_TEXT_BYTES
                || !ids.insert(entry.original_id)
            {
                return Err(PortableError::Invalid);
            }
            total_text_bytes = total_text_bytes.saturating_add(entry.text.len());
            if total_text_bytes > MAX_PORTABLE_JSON_BYTES {
                return Err(PortableError::TooLarge {
                    bytes: total_text_bytes as u64,
                    max: MAX_PORTABLE_JSON_BYTES,
                });
            }
        }
        Ok(())
    }
}

impl std::fmt::Display for PortableError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("portable history file operation failed"),
            Self::Json(_) => formatter.write_str("portable history JSON is malformed"),
            Self::Invalid => formatter.write_str("portable history data is invalid"),
            Self::UnsupportedVersion(version) => {
                write!(
                    formatter,
                    "portable history format version {version} is unsupported"
                )
            }
            Self::TooLarge { bytes, max } => {
                write!(
                    formatter,
                    "portable history size {bytes} exceeds maximum {max} bytes"
                )
            }
            Self::ConfirmationRequired => {
                formatter.write_str("plaintext export requires explicit confirmation")
            }
            Self::TargetExists(path) => {
                write!(
                    formatter,
                    "refusing to overwrite export file: {}",
                    path.display()
                )
            }
            Self::UnsafeFile(path) => {
                write!(
                    formatter,
                    "refusing unsafe import/export path: {}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PortableError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for PortableError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

struct TempFile {
    path: PathBuf,
    file: Option<fs::File>,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn create_temp_file(directory: &Path) -> Result<TempFile, PortableError> {
    for _ in 0..MAX_TEMP_FILE_ATTEMPTS {
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".history-export-{}-{sequence}.partial",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                return Ok(TempFile {
                    path,
                    file: Some(file),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(PortableError::Io(error)),
        }
    }
    Err(PortableError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot allocate a unique portable export temporary file",
    )))
}
