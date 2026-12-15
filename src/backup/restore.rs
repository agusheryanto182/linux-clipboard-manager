use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::config::settings::AppSettings;

#[derive(Clone)]
pub enum BackupCredentials {
    SecretService,
    Passphrase(SecretString),
}

impl BackupCredentials {
    pub(crate) fn passphrase_for_recovery(&self) -> Option<SecretString> {
        match self {
            Self::SecretService => None,
            Self::Passphrase(passphrase) => Some(passphrase.clone()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RestoreReport {
    pub restored_entries: u64,
    pub recovery_backup: String,
    pub settings: AppSettings,
    pub runtime_controls_applied: bool,
}
