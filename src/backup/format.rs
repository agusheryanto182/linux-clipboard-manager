use std::io::{Cursor, Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::maintenance::limits::MAX_BACKUP_SNAPSHOT_BYTES;

use super::BackupError;

pub const BACKUP_FORMAT_VERSION: u16 = 1;
pub(crate) const MAGIC: &[u8] = b"LINUX-CLIPBOARD-BACKUP\0";
pub(crate) const MAX_HEADER_BYTES: usize = 16 * 1024;
pub(crate) const MAX_BACKUP_CONFIG_BYTES: usize = 64 * 1024;
pub(crate) const MAX_PLAINTEXT_BYTES: usize =
    MAGIC.len() + 4 + MAX_HEADER_BYTES + MAX_BACKUP_CONFIG_BYTES + MAX_BACKUP_SNAPSHOT_BYTES;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackupHeader {
    pub format_version: u16,
    pub schema_version: i64,
    pub created_at: i64,
    pub config_bytes: u64,
    pub config_sha256: [u8; 32],
    pub database_bytes: u64,
    pub database_sha256: [u8; 32],
}

impl BackupHeader {
    pub(crate) fn new(
        database: &[u8],
        config: &[u8],
        schema_version: i64,
        created_at: i64,
    ) -> Result<Self, BackupError> {
        if database.len() > MAX_BACKUP_SNAPSHOT_BYTES {
            return Err(BackupError::SnapshotTooLarge {
                bytes: database.len() as u64,
                max: MAX_BACKUP_SNAPSHOT_BYTES,
            });
        }
        if config.len() > MAX_BACKUP_CONFIG_BYTES {
            return Err(BackupError::SnapshotTooLarge {
                bytes: config.len() as u64,
                max: MAX_BACKUP_CONFIG_BYTES,
            });
        }
        if schema_version <= 0 || created_at < 0 {
            return Err(BackupError::InvalidFormat);
        }
        Ok(Self {
            format_version: BACKUP_FORMAT_VERSION,
            schema_version,
            created_at,
            config_bytes: config.len() as u64,
            config_sha256: Sha256::digest(config).into(),
            database_bytes: database.len() as u64,
            database_sha256: Sha256::digest(database).into(),
        })
    }
}

pub(crate) fn write_payload(
    writer: &mut impl Write,
    header: &BackupHeader,
    config: &[u8],
    database: &[u8],
) -> Result<(), BackupError> {
    let header_bytes = serde_json::to_vec(header).map_err(BackupError::Metadata)?;
    if header_bytes.len() > MAX_HEADER_BYTES {
        return Err(BackupError::InvalidFormat);
    }
    writer.write_all(MAGIC)?;
    writer.write_all(&(header_bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&header_bytes)?;
    writer.write_all(config)?;
    writer.write_all(database)?;
    Ok(())
}

pub(crate) fn read_payload(
    payload: Vec<u8>,
) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError> {
    let mut reader = Cursor::new(payload);
    let mut magic = vec![0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(BackupError::InvalidFormat);
    }
    let mut length_bytes = [0; 4];
    reader.read_exact(&mut length_bytes)?;
    let header_length = u32::from_be_bytes(length_bytes) as usize;
    if header_length == 0 || header_length > MAX_HEADER_BYTES {
        return Err(BackupError::InvalidFormat);
    }
    let mut header_bytes = vec![0; header_length];
    reader.read_exact(&mut header_bytes)?;
    let header: BackupHeader =
        serde_json::from_slice(&header_bytes).map_err(BackupError::Metadata)?;
    if header.format_version != BACKUP_FORMAT_VERSION {
        return Err(BackupError::UnsupportedFormat(header.format_version));
    }
    if header.schema_version <= 0 {
        return Err(BackupError::UnsupportedSchema(header.schema_version));
    }
    if header.config_bytes > MAX_BACKUP_CONFIG_BYTES as u64 {
        return Err(BackupError::SnapshotTooLarge {
            bytes: header.config_bytes,
            max: MAX_BACKUP_CONFIG_BYTES,
        });
    }
    if header.database_bytes > MAX_BACKUP_SNAPSHOT_BYTES as u64 {
        return Err(BackupError::SnapshotTooLarge {
            bytes: header.database_bytes,
            max: MAX_BACKUP_SNAPSHOT_BYTES,
        });
    }
    let mut config = vec![0; header.config_bytes as usize];
    reader.read_exact(&mut config)?;
    let mut database = vec![0; header.database_bytes as usize];
    reader.read_exact(&mut database)?;
    let mut trailing = [0; 1];
    if reader.read(&mut trailing)? != 0 {
        return Err(BackupError::InvalidFormat);
    }
    let config_digest = Sha256::digest(&config);
    let database_digest = Sha256::digest(&database);
    if config_digest[..] != header.config_sha256[..]
        || database_digest[..] != header.database_sha256[..]
    {
        return Err(BackupError::IntegrityMismatch);
    }
    Ok((header, config, database))
}
