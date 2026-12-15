//! Validated, user-local application settings.

use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::maintenance::limits::Limits;

use super::paths::{ConfigPathError, ensure_config_directory};

const SETTINGS_FILE_NAME: &str = "config.toml";
const SETTINGS_FILE_MODE: u32 = 0o600;
const MAX_SETTINGS_FILE_BYTES: usize = 64 * 1024;
const MAX_EXCLUDED_APPLICATIONS: usize = 64;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    Mocha,
    System,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub global_shortcut: String,
    pub automatic_startup: bool,
    pub recording_enabled: bool,
    pub max_history_entries: u32,
    pub max_entry_bytes: usize,
    pub max_history_bytes: u64,
    pub retention_days: u16,
    pub automatic_cleaning: bool,
    pub automatic_backup: bool,
    pub backup_frequency_days: u16,
    pub backup_retention: u8,
    pub backup_storage_bytes: u64,
    pub backup_location: Option<PathBuf>,
    pub excluded_applications: Vec<String>,
    pub respect_sensitive_hints: bool,
    pub theme: ThemePreference,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            global_shortcut: "Super+Shift+V".to_owned(),
            automatic_startup: false,
            recording_enabled: true,
            max_history_entries: 10_000,
            max_entry_bytes: 256 * 1024,
            max_history_bytes: 50 * 1024 * 1024,
            retention_days: 30,
            automatic_cleaning: true,
            automatic_backup: false,
            backup_frequency_days: 1,
            backup_retention: 3,
            backup_storage_bytes: 150 * 1024 * 1024,
            backup_location: None,
            excluded_applications: Vec::new(),
            respect_sensitive_hints: true,
            theme: ThemePreference::Mocha,
        }
    }
}

impl AppSettings {
    pub fn history_limits(&self) -> Limits {
        Limits {
            max_entries: self.max_history_entries,
            max_entry_bytes: self.max_entry_bytes,
            max_history_bytes: self.max_history_bytes,
            retention_days: self.retention_days,
            periodic_cleaning: self.automatic_cleaning,
        }
    }
    pub fn validate(&self) -> Result<(), SettingsValidationError> {
        if !valid_shortcut(&self.global_shortcut) {
            return Err(SettingsValidationError::InvalidShortcut);
        }
        if self.max_history_entries == 0
            || self.max_history_bytes == 0
            || self.max_history_bytes > i64::MAX as u64
            || self.max_entry_bytes as u64 > self.max_history_bytes
        {
            return Err(SettingsValidationError::InvalidHistoryLimits);
        }
        if self.max_entry_bytes == 0 || self.max_entry_bytes > 256 * 1024 {
            return Err(SettingsValidationError::InvalidEntryLimit);
        }
        if self.retention_days == 0
            || self.backup_frequency_days == 0
            || self.backup_retention == 0
            || self.backup_storage_bytes == 0
        {
            return Err(SettingsValidationError::InvalidRetentionOrBackupLimits);
        }
        if self
            .backup_location
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err(SettingsValidationError::RelativeBackupLocation);
        }
        if self.excluded_applications.len() > MAX_EXCLUDED_APPLICATIONS
            || self.excluded_applications.iter().any(|application| {
                application.is_empty()
                    || application.len() > 255
                    || application.chars().any(char::is_control)
            })
        {
            return Err(SettingsValidationError::InvalidApplicationExclusions);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsValidationError {
    InvalidShortcut,
    InvalidHistoryLimits,
    InvalidEntryLimit,
    InvalidRetentionOrBackupLimits,
    RelativeBackupLocation,
    InvalidApplicationExclusions,
}

impl std::fmt::Display for SettingsValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidShortcut => "global shortcut format is invalid",
            Self::InvalidHistoryLimits => "history limits are invalid",
            Self::InvalidEntryLimit => "maximum entry size is invalid",
            Self::InvalidRetentionOrBackupLimits => "retention or backup limits are invalid",
            Self::RelativeBackupLocation => "backup location must be an absolute path",
            Self::InvalidApplicationExclusions => "application exclusion list is invalid",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for SettingsValidationError {}

#[derive(Debug)]
pub enum SettingsError {
    Path(ConfigPathError),
    Io(io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
    InvalidUtf8,
    Invalid(SettingsValidationError),
    UnsafeFile(PathBuf),
    FileTooLarge { bytes: usize, max: usize },
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(error) => write!(formatter, "settings path error: {error}"),
            Self::Io(_) => formatter.write_str("settings file operation failed"),
            Self::Parse(_) => {
                formatter.write_str("settings file is malformed or has unknown fields")
            }
            Self::Serialize(_) => formatter.write_str("cannot serialize settings"),
            Self::InvalidUtf8 => formatter.write_str("settings file is not valid UTF-8"),
            Self::Invalid(error) => write!(formatter, "settings are invalid: {error}"),
            Self::UnsafeFile(path) => {
                write!(
                    formatter,
                    "refusing unsafe settings file: {}",
                    path.display()
                )
            }
            Self::FileTooLarge { bytes, max } => {
                write!(
                    formatter,
                    "settings file size {bytes} exceeds maximum {max} bytes"
                )
            }
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Parse(error) => Some(error),
            Self::Serialize(error) => Some(error),
            Self::InvalidUtf8 => None,
            Self::Invalid(error) => Some(error),
            Self::UnsafeFile(_) | Self::FileTooLarge { .. } => None,
        }
    }
}

impl From<ConfigPathError> for SettingsError {
    fn from(error: ConfigPathError) -> Self {
        Self::Path(error)
    }
}

impl From<io::Error> for SettingsError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub struct SettingsStore {
    directory: PathBuf,
    file: PathBuf,
    owner_uid: u32,
}

impl SettingsStore {
    pub fn open(config_directory: &Path) -> Result<Self, SettingsError> {
        let directory = ensure_config_directory(config_directory)?;
        let metadata = fs::symlink_metadata(&directory)?;
        Ok(Self {
            file: directory.join(SETTINGS_FILE_NAME),
            directory,
            owner_uid: metadata.uid(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    pub fn load_or_default(&self) -> Result<AppSettings, SettingsError> {
        let metadata = match fs::symlink_metadata(&self.file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(AppSettings::default());
            }
            Err(error) => return Err(SettingsError::Io(error)),
        };
        self.validate_settings_file(&metadata)?;
        if metadata.len() > MAX_SETTINGS_FILE_BYTES as u64 {
            return Err(SettingsError::FileTooLarge {
                bytes: metadata.len().min(usize::MAX as u64) as usize,
                max: MAX_SETTINGS_FILE_BYTES,
            });
        }
        let mut contents = Vec::with_capacity(metadata.len() as usize);
        OpenOptions::new()
            .read(true)
            .open(&self.file)?
            .take((MAX_SETTINGS_FILE_BYTES + 1) as u64)
            .read_to_end(&mut contents)?;
        if contents.len() > MAX_SETTINGS_FILE_BYTES {
            return Err(SettingsError::FileTooLarge {
                bytes: contents.len(),
                max: MAX_SETTINGS_FILE_BYTES,
            });
        }
        let contents = String::from_utf8(contents).map_err(|_| SettingsError::InvalidUtf8)?;
        let settings: AppSettings = toml::from_str(&contents).map_err(SettingsError::Parse)?;
        settings.validate().map_err(SettingsError::Invalid)?;
        Ok(settings)
    }

    pub fn serialize(&self) -> Result<Vec<u8>, SettingsError> {
        self.serialize_snapshot().map(|(_, contents)| contents)
    }

    pub fn serialize_snapshot(&self) -> Result<(AppSettings, Vec<u8>), SettingsError> {
        let settings = self.load_or_default()?;
        let contents = toml::to_string_pretty(&settings).map_err(SettingsError::Serialize)?;
        if contents.len() > MAX_SETTINGS_FILE_BYTES {
            return Err(SettingsError::FileTooLarge {
                bytes: contents.len(),
                max: MAX_SETTINGS_FILE_BYTES,
            });
        }
        Ok((settings, contents.into_bytes()))
    }

    pub fn save_atomic(&self, settings: &AppSettings) -> Result<(), SettingsError> {
        settings.validate().map_err(SettingsError::Invalid)?;
        let contents = toml::to_string_pretty(settings).map_err(SettingsError::Serialize)?;
        if contents.len() > MAX_SETTINGS_FILE_BYTES {
            return Err(SettingsError::FileTooLarge {
                bytes: contents.len(),
                max: MAX_SETTINGS_FILE_BYTES,
            });
        }
        match fs::symlink_metadata(&self.file) {
            Ok(metadata) => self.validate_settings_file(&metadata)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(SettingsError::Io(error)),
        }

        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = self.directory.join(format!(
            ".{SETTINGS_FILE_NAME}.tmp-{}-{sequence}",
            std::process::id()
        ));
        let mut temporary_guard = TemporaryFile::create(&temporary)?;
        temporary_guard.file.write_all(contents.as_bytes())?;
        temporary_guard.file.sync_all()?;
        fs::rename(&temporary, &self.file)?;
        FileSync::sync_directory(&self.directory)?;
        Ok(())
    }

    fn validate_settings_file(&self, metadata: &Metadata) -> Result<(), SettingsError> {
        if !metadata.file_type().is_file()
            || metadata.uid() != self.owner_uid
            || metadata.nlink() != 1
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err(SettingsError::UnsafeFile(self.file.clone()));
        }
        Ok(())
    }
}

struct TemporaryFile {
    path: PathBuf,
    file: fs::File,
}

impl TemporaryFile {
    fn create(path: &Path) -> Result<Self, SettingsError> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(SETTINGS_FILE_MODE)
            .open(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
        })
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct FileSync;

impl FileSync {
    fn sync_directory(directory: &Path) -> Result<(), SettingsError> {
        fs::File::open(directory)?.sync_all()?;
        Ok(())
    }
}

fn valid_shortcut(shortcut: &str) -> bool {
    if shortcut.is_empty() || shortcut.len() > 128 || shortcut.chars().any(char::is_control) {
        return false;
    }
    let parts: Vec<&str> = shortcut.split('+').collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return false;
    }
    let key = parts[parts.len() - 1];
    let valid_key = key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric()
        || matches!(key, "Space" | "Tab" | "Return" | "Escape")
        || key
            .strip_prefix('F')
            .and_then(|number| number.parse::<u8>().ok())
            .is_some_and(|number| (1..=12).contains(&number));
    if !valid_key {
        return false;
    }
    let mut modifiers = std::collections::HashSet::new();
    parts[..parts.len() - 1].iter().all(|modifier| {
        matches!(*modifier, "Super" | "Ctrl" | "Alt" | "Shift") && modifiers.insert(*modifier)
    })
}
