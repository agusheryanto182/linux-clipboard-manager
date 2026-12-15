use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::config::settings::{AppSettings, SettingsStore};
use crate::history::HistoryClient;
use crate::history::migrations::CURRENT_SCHEMA_VERSION;

use super::keys::SecretServiceKeyStore;
use super::writer::{
    MAX_BACKUP_FILE_BYTES, decrypt_backup, decrypt_backup_with_passphrase,
    validate_backup_directory, write_verified_backup, write_verified_backup_with_passphrase,
};
use super::{BackupCredentials, BackupError, RestoreReport};

const MAX_BACKUP_DIRECTORY_ENTRIES: usize = 10_000;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackupReceipt {
    pub file_name: String,
    pub bytes: u64,
    pub created_at: i64,
    pub rotation: RotationReport,
    pub rotation_warning: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupInfo {
    pub file_name: String,
    pub bytes: u64,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RotationReport {
    pub removed: u32,
    pub retained: u32,
    pub total_bytes: u64,
    pub budget_exceeded: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackupDeletionReport {
    pub removed: u32,
    pub failed: u32,
}

#[derive(Clone)]
pub struct BackupManager {
    directory: PathBuf,
    key_store: SecretServiceKeyStore,
}

impl BackupManager {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            key_store: SecretServiceKeyStore,
        }
    }

    pub fn setup_key(&self) -> Result<(), BackupError> {
        let _identity = self.key_store.create_identity()?;
        Ok(())
    }

    pub fn list_backups(&self) -> Result<Vec<BackupInfo>, BackupError> {
        validate_backup_directory(&self.directory)?;
        let directory_metadata = fs::symlink_metadata(&self.directory)?;
        let mut scanned = 0;
        let mut backups = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            scanned += 1;
            if scanned > MAX_BACKUP_DIRECTORY_ENTRIES {
                return Err(BackupError::TooManyFiles {
                    max: MAX_BACKUP_DIRECTORY_ENTRIES,
                });
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some(created_at) = parse_backup_timestamp(&name) else {
                continue;
            };
            let metadata = fs::symlink_metadata(entry.path())?;
            if !metadata.file_type().is_file()
                || metadata.uid() != directory_metadata.uid()
                || metadata.nlink() != 1
                || metadata.permissions().mode() & 0o077 != 0
            {
                continue;
            }
            backups.push(BackupInfo {
                file_name: name,
                bytes: metadata.len(),
                created_at,
            });
        }
        backups.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        Ok(backups)
    }

    pub fn delete_all_backups(&self) -> Result<BackupDeletionReport, BackupError> {
        let backups = self.list_backups()?;
        let mut report = BackupDeletionReport::default();
        for backup in &backups {
            if remove_owned_backup(&self.directory, backup).is_ok() {
                report.removed += 1;
            } else {
                report.failed += 1;
            }
        }
        Ok(report)
    }

    pub fn rotate_after_verified(
        &self,
        newest: &BackupInfo,
        max_retained: u8,
        storage_budget: u64,
    ) -> Result<RotationReport, BackupError> {
        if max_retained == 0 || storage_budget == 0 {
            return Err(BackupError::InvalidFormat);
        }
        let mut backups = self.list_backups()?;
        if !backups.iter().any(|backup| backup == newest) {
            return Err(BackupError::IntegrityMismatch);
        }
        backups.sort_by(|left, right| left.created_at.cmp(&right.created_at));
        let mut total_bytes = backups
            .iter()
            .fold(0u64, |total, backup| total.saturating_add(backup.bytes));
        let mut removed = 0;
        for backup in backups.iter().filter(|backup| backup != &newest) {
            if backups.len().saturating_sub(removed as usize) <= usize::from(max_retained)
                && total_bytes <= storage_budget
            {
                break;
            }
            remove_owned_backup(&self.directory, backup)?;
            removed += 1;
            total_bytes = total_bytes.saturating_sub(backup.bytes);
        }
        let retained = backups.len().saturating_sub(removed as usize) as u32;
        Ok(RotationReport {
            removed,
            retained,
            total_bytes,
            budget_exceeded: total_bytes > storage_budget,
        })
    }

    pub fn create(
        &self,
        history: &HistoryClient,
        settings: &SettingsStore,
        passphrase: Option<SecretString>,
    ) -> Result<BackupReceipt, BackupError> {
        let database = history.snapshot_bytes().map_err(BackupError::History)?;
        let (app_settings, config) = settings
            .serialize_snapshot()
            .map_err(|error| BackupError::Settings(error.to_string()))?;
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let path = self.directory.join(format!("backup-{created_at}.age"));

        if let Some(passphrase) = passphrase {
            write_verified_backup_with_passphrase(
                &path,
                database,
                config,
                CURRENT_SCHEMA_VERSION,
                created_at,
                passphrase,
            )?;
        } else {
            let identity = self.key_store.load_identity()?;
            let recipient = identity.to_public();
            write_verified_backup(
                &path,
                database,
                config,
                CURRENT_SCHEMA_VERSION,
                created_at,
                &recipient,
                &identity,
            )?;
        }

        let metadata = fs::symlink_metadata(&path)?;
        let info = BackupInfo {
            file_name: path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(BackupError::InvalidFormat)?
                .to_owned(),
            bytes: metadata.len(),
            created_at,
        };
        let (rotation, rotation_warning) = match self.rotate_after_verified(
            &info,
            app_settings.backup_retention,
            app_settings.backup_storage_bytes,
        ) {
            Ok(report) => (report, None),
            Err(error) => (RotationReport::default(), Some(error.to_string())),
        };
        Ok(BackupReceipt {
            file_name: info.file_name,
            bytes: info.bytes,
            created_at,
            rotation,
            rotation_warning,
        })
    }

    pub fn restore(
        &self,
        file_name: &str,
        credentials: BackupCredentials,
        history: &HistoryClient,
        settings: &SettingsStore,
    ) -> Result<RestoreReport, BackupError> {
        let backup_info = self
            .list_backups()?
            .into_iter()
            .find(|backup| backup.file_name == file_name)
            .ok_or(BackupError::NotFound)?;
        let backup_path = self.directory.join(&backup_info.file_name);
        let metadata = fs::symlink_metadata(&backup_path)?;
        if metadata.len() > MAX_BACKUP_FILE_BYTES as u64 {
            return Err(BackupError::SnapshotTooLarge {
                bytes: metadata.len(),
                max: MAX_BACKUP_FILE_BYTES,
            });
        }
        let encrypted = fs::read(&backup_path)?;
        let (header, config_bytes, database_bytes) = match &credentials {
            BackupCredentials::SecretService => {
                let identity = self.key_store.load_identity()?;
                decrypt_backup(&encrypted, &identity)?
            }
            BackupCredentials::Passphrase(passphrase) => {
                decrypt_backup_with_passphrase(&encrypted, passphrase.clone())?
            }
        };
        if header.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(BackupError::UnsupportedSchema(header.schema_version));
        }
        let config_text =
            String::from_utf8(config_bytes).map_err(|_| BackupError::InvalidFormat)?;
        let mut restored_settings: AppSettings =
            toml::from_str(&config_text).map_err(|_| BackupError::InvalidFormat)?;
        restored_settings
            .validate()
            .map_err(|_| BackupError::InvalidFormat)?;
        restored_settings.automatic_backup = false;
        restored_settings.respect_sensitive_hints = true;

        let previous_settings = settings
            .load_or_default()
            .map_err(|error| BackupError::Settings(error.to_string()))?;
        let previous_database =
            history
                .snapshot_bytes()
                .map_err(|error| BackupError::RestoreStage {
                    stage: "capturing the recovery snapshot",
                    source: Box::new(BackupError::History(error)),
                })?;
        let recovery_backup = self
            .create(history, settings, credentials.passphrase_for_recovery())
            .map_err(|error| BackupError::RestoreStage {
                stage: "creating the recovery backup",
                source: Box::new(error),
            })?
            .file_name;

        let restored_entries = history
            .restore_snapshot(database_bytes.clone(), restored_settings.history_limits())
            .map_err(|error| BackupError::RestoreStage {
                stage: "replacing the history database",
                source: Box::new(BackupError::History(error)),
            })?;
        if let Err(error) = settings.save_atomic(&restored_settings) {
            if history
                .restore_snapshot(
                    previous_database.clone(),
                    previous_settings.history_limits(),
                )
                .is_err()
            {
                return Err(BackupError::RestoreStage {
                    stage: "rolling back the history database",
                    source: Box::new(BackupError::RollbackFailed),
                });
            }
            return Err(BackupError::RestoreStage {
                stage: "saving restored settings",
                source: Box::new(BackupError::Settings(error.to_string())),
            });
        }
        Ok(RestoreReport {
            restored_entries,
            recovery_backup,
            settings: restored_settings,
            runtime_controls_applied: false,
        })
    }
}

fn parse_backup_timestamp(file_name: &str) -> Option<i64> {
    file_name
        .strip_prefix("backup-")?
        .strip_suffix(".age")?
        .parse::<i64>()
        .ok()
        .filter(|timestamp| *timestamp >= 0)
}

fn remove_owned_backup(directory: &Path, backup: &BackupInfo) -> Result<(), BackupError> {
    let path = directory.join(&backup.file_name);
    let directory_metadata = fs::symlink_metadata(directory)?;
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.file_type().is_file()
        || metadata.uid() != directory_metadata.uid()
        || metadata.nlink() != 1
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(BackupError::UnsafeDirectory(path));
    }
    fs::remove_file(path)?;
    Ok(())
}
