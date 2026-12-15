use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::config::settings::SettingsStore;
use crate::history::HistoryClient;
use crate::history::migrations::CURRENT_SCHEMA_VERSION;

use super::BackupError;
use super::keys::SecretServiceKeyStore;
use super::writer::{write_verified_backup, write_verified_backup_with_passphrase};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackupReceipt {
    pub file_name: String,
    pub bytes: u64,
    pub created_at: i64,
}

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

    pub fn create(
        &self,
        history: &HistoryClient,
        settings: &SettingsStore,
        passphrase: Option<SecretString>,
    ) -> Result<BackupReceipt, BackupError> {
        let database = history
            .snapshot_bytes()
            .map_err(|error| BackupError::History(error.to_string()))?;
        let config = settings
            .serialize()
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
        Ok(BackupReceipt {
            file_name: path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(BackupError::InvalidFormat)?
                .to_owned(),
            bytes: metadata.len(),
            created_at,
        })
    }
}
