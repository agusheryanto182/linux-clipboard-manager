use std::collections::HashMap;
use std::str::FromStr;

use age::pq::{Identity, Recipient};
use age::secrecy::{ExposeSecret, SecretString};
use secret_service::EncryptionType;
use secret_service::blocking::SecretService;

use super::BackupError;

const APPLICATION_ATTRIBUTE: &str = "application";
const PURPOSE_ATTRIBUTE: &str = "purpose";
const APPLICATION_ID: &str = "io.github.agusheryanto182.LinuxClipboardManager";
const BACKUP_IDENTITY_PURPOSE: &str = "age-backup-identity-v1";
const ITEM_LABEL: &str = "Linux Clipboard Manager backup identity";
const IDENTITY_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

#[derive(Clone, Copy, Debug, Default)]
pub struct SecretServiceKeyStore;

impl SecretServiceKeyStore {
    pub fn create_identity(&self) -> Result<Identity, BackupError> {
        let service = SecretService::connect(EncryptionType::Dh)
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        let collection = service
            .get_default_collection()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        collection
            .ensure_unlocked()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        let found = collection
            .search_items(identity_attributes())
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        if !found.is_empty() {
            return Err(BackupError::KeyStore(
                "an application backup identity already exists".to_owned(),
            ));
        }

        let identity = Identity::generate();
        let encoded_identity = SecretString::from(identity.to_string());
        collection
            .create_item(
                ITEM_LABEL,
                identity_attributes(),
                encoded_identity.expose_secret().as_bytes(),
                false,
                IDENTITY_CONTENT_TYPE,
            )
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        Ok(identity)
    }

    pub fn load_identity(&self) -> Result<Identity, BackupError> {
        let service = SecretService::connect(EncryptionType::Dh)
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        let collection = service
            .get_default_collection()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        collection
            .ensure_unlocked()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        let mut found = collection
            .search_items(identity_attributes())
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        if found.len() != 1 {
            return Err(BackupError::KeyStore(
                "the application backup identity is missing or ambiguous".to_owned(),
            ));
        }
        let item = found.remove(0);
        if item
            .is_locked()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?
        {
            return Err(BackupError::KeyStore(
                "the application backup identity is locked".to_owned(),
            ));
        }
        let secret = item
            .get_secret()
            .map_err(|error| BackupError::KeyStore(error.to_string()))?;
        let identity_text = SecretString::from(
            String::from_utf8(secret)
                .map_err(|_| BackupError::KeyStore("stored identity is malformed".to_owned()))?,
        );
        Identity::from_str(identity_text.expose_secret())
            .map_err(|_| BackupError::KeyStore("stored identity is malformed".to_owned()))
    }

    pub fn load_recipient(&self) -> Result<Recipient, BackupError> {
        Ok(self.load_identity()?.to_public())
    }
}

fn identity_attributes() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        (APPLICATION_ATTRIBUTE, APPLICATION_ID),
        (PURPOSE_ATTRIBUTE, BACKUP_IDENTITY_PURPOSE),
    ])
}
