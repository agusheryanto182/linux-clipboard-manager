use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use age::secrecy::{ExposeSecret, SecretString};
use age::{Decryptor, Encryptor};
use sha2::{Digest, Sha256};

use crate::maintenance::limits::MAX_BACKUP_SNAPSHOT_BYTES;

use super::BackupError;
use super::format::{
    BACKUP_FORMAT_VERSION, BackupHeader, MAX_HEADER_BYTES, MAX_PLAINTEXT_BYTES, read_payload,
    write_payload,
};

pub(crate) const MAX_BACKUP_FILE_BYTES: usize =
    MAX_BACKUP_SNAPSHOT_BYTES + MAX_HEADER_BYTES + 1024 * 1024;
const MAX_PASSPHRASE_BYTES: usize = 1024;
/// Fixed scrypt cost (N = 2^18, 256 MiB peak), matching Go age's default.
/// age's own calibration targets ~1 s and picked 2^15–2^20 (up to 1 GiB)
/// on the same host, making backup memory unbounded and nondeterministic.
const PASSPHRASE_SCRYPT_LOG_N: u8 = 18;
/// Restore accepts older calibrated backups up to 2^20 (1 GiB, the highest
/// observed) regardless of how fast this host calibrates, and no more.
const MAX_PASSPHRASE_SCRYPT_LOG_N: u8 = 20;
static PARTIAL_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub fn encrypt_snapshot(
    snapshot: &[u8],
    schema_version: i64,
    created_at: i64,
    recipient: &age::pq::Recipient,
) -> Result<Vec<u8>, BackupError> {
    encrypt_backup(snapshot, &[], schema_version, created_at, recipient)
}

pub fn encrypt_snapshot_with_passphrase(
    snapshot: &[u8],
    schema_version: i64,
    created_at: i64,
    passphrase: SecretString,
) -> Result<Vec<u8>, BackupError> {
    validate_passphrase(&passphrase)?;
    encrypt_backup_with_passphrase(snapshot, &[], schema_version, created_at, passphrase)
}

pub fn encrypt_backup(
    database: &[u8],
    config: &[u8],
    schema_version: i64,
    created_at: i64,
    recipient: &age::pq::Recipient,
) -> Result<Vec<u8>, BackupError> {
    let header = BackupHeader::new(database, config, schema_version, created_at)?;
    encrypt_to_writer(Vec::new(), &header, config, database, recipient)
}

pub fn encrypt_backup_with_passphrase(
    database: &[u8],
    config: &[u8],
    schema_version: i64,
    created_at: i64,
    passphrase: SecretString,
) -> Result<Vec<u8>, BackupError> {
    validate_passphrase(&passphrase)?;
    let header = BackupHeader::new(database, config, schema_version, created_at)?;
    let recipient = passphrase_recipient(passphrase);
    encrypt_to_writer(Vec::new(), &header, config, database, &recipient)
}

pub fn decrypt_snapshot(
    encrypted: &[u8],
    identity: &age::pq::Identity,
) -> Result<(BackupHeader, Vec<u8>), BackupError> {
    let (header, _, database) = decrypt_backup(encrypted, identity)?;
    Ok((header, database))
}

pub fn decrypt_snapshot_with_passphrase(
    encrypted: &[u8],
    passphrase: SecretString,
) -> Result<(BackupHeader, Vec<u8>), BackupError> {
    validate_passphrase(&passphrase)?;
    let identity = passphrase_identity(passphrase);
    let (header, _, database) = decrypt_backup_with_identity(encrypted, &identity)?;
    Ok((header, database))
}

pub fn decrypt_backup(
    encrypted: &[u8],
    identity: &age::pq::Identity,
) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError> {
    decrypt_backup_with_identity(encrypted, identity)
}

pub fn decrypt_backup_with_passphrase(
    encrypted: &[u8],
    passphrase: SecretString,
) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError> {
    validate_passphrase(&passphrase)?;
    let identity = passphrase_identity(passphrase);
    decrypt_backup_with_identity(encrypted, &identity)
}

fn passphrase_recipient(passphrase: SecretString) -> age::scrypt::Recipient {
    let mut recipient = age::scrypt::Recipient::new(passphrase);
    recipient.set_work_factor(PASSPHRASE_SCRYPT_LOG_N);
    recipient
}

fn passphrase_identity(passphrase: SecretString) -> age::scrypt::Identity {
    let mut identity = age::scrypt::Identity::new(passphrase);
    identity.set_max_work_factor(MAX_PASSPHRASE_SCRYPT_LOG_N);
    identity
}

fn decrypt_backup_with_identity(
    encrypted: &[u8],
    identity: &dyn age::Identity,
) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError> {
    if encrypted.len() > MAX_BACKUP_FILE_BYTES {
        return Err(BackupError::SnapshotTooLarge {
            bytes: encrypted.len() as u64,
            max: MAX_BACKUP_FILE_BYTES,
        });
    }
    let decryptor = Decryptor::new(Cursor::new(encrypted))
        .map_err(|error| BackupError::Age(error.to_string()))?;
    let mut age_reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|error| BackupError::Age(error.to_string()))?;
    let mut decoder = zstd::stream::Decoder::new(&mut age_reader)?;
    let mut payload = Vec::new();
    decoder
        .by_ref()
        .take((MAX_PLAINTEXT_BYTES + 1) as u64)
        .read_to_end(&mut payload)?;
    if payload.len() > MAX_PLAINTEXT_BYTES {
        return Err(BackupError::SnapshotTooLarge {
            bytes: payload.len() as u64,
            max: MAX_PLAINTEXT_BYTES,
        });
    }
    let mut encrypted_stream = decoder.finish();
    let mut trailing = [0; 1];
    if encrypted_stream.read(&mut trailing)? != 0 {
        return Err(BackupError::InvalidFormat);
    }
    read_payload(payload)
}

pub fn write_verified_backup(
    path: &Path,
    database: Vec<u8>,
    config: Vec<u8>,
    schema_version: i64,
    created_at: i64,
    recipient: &age::pq::Recipient,
    identity: &age::pq::Identity,
) -> Result<BackupHeader, BackupError> {
    write_verified_backup_with(
        path,
        database,
        config,
        schema_version,
        created_at,
        |file, header, config, database| {
            encrypt_to_writer(file, header, config, database, recipient)
        },
        |encrypted| decrypt_backup(encrypted, identity),
    )
}

pub fn write_verified_backup_with_passphrase(
    path: &Path,
    database: Vec<u8>,
    config: Vec<u8>,
    schema_version: i64,
    created_at: i64,
    passphrase: SecretString,
) -> Result<BackupHeader, BackupError> {
    validate_passphrase(&passphrase)?;
    let recipient = passphrase_recipient(passphrase.clone());
    let identity = passphrase_identity(passphrase);
    write_verified_backup_with(
        path,
        database,
        config,
        schema_version,
        created_at,
        move |file, header, config, database| {
            encrypt_to_writer(file, header, config, database, &recipient)
        },
        move |encrypted| decrypt_backup_with_identity(encrypted, &identity),
    )
}

fn write_verified_backup_with<Encrypt, Verify>(
    path: &Path,
    database: Vec<u8>,
    config: Vec<u8>,
    schema_version: i64,
    created_at: i64,
    encrypt: Encrypt,
    verify: Verify,
) -> Result<BackupHeader, BackupError>
where
    Encrypt: FnOnce(fs::File, &BackupHeader, &[u8], &[u8]) -> Result<fs::File, BackupError>,
    Verify: FnOnce(&[u8]) -> Result<(BackupHeader, Vec<u8>, Vec<u8>), BackupError>,
{
    if database.len() > MAX_BACKUP_SNAPSHOT_BYTES {
        return Err(BackupError::SnapshotTooLarge {
            bytes: database.len() as u64,
            max: MAX_BACKUP_SNAPSHOT_BYTES,
        });
    }
    if config.len() > super::format::MAX_BACKUP_CONFIG_BYTES {
        return Err(BackupError::SnapshotTooLarge {
            bytes: config.len() as u64,
            max: super::format::MAX_BACKUP_CONFIG_BYTES,
        });
    }
    let directory = path
        .parent()
        .ok_or_else(|| BackupError::UnsafeDirectory(path.to_path_buf()))?;
    validate_backup_directory(directory)?;
    match fs::symlink_metadata(path) {
        Ok(_) => return Err(BackupError::TargetExists(path.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(BackupError::Io(error)),
    }

    let header = BackupHeader::new(&database, &config, schema_version, created_at)?;
    let mut partial = create_partial_file(directory)?;
    let file = partial
        .file
        .take()
        .ok_or_else(|| BackupError::Io(io::Error::other("backup partial file is unavailable")))?;
    let file = encrypt(file, &header, &config, &database)?;
    file.sync_all()?;
    drop(file);
    drop(database);
    drop(config);

    let metadata = fs::symlink_metadata(&partial.path)?;
    if !metadata.file_type().is_file()
        || metadata.nlink() != 1
        || metadata.permissions().mode() & 0o077 != 0
        || metadata.len() > MAX_BACKUP_FILE_BYTES as u64
    {
        return Err(BackupError::UnsafeDirectory(partial.path.clone()));
    }
    let encrypted = fs::read(&partial.path)?;
    let (verified_header, verified_config, verified_database) = verify(&encrypted)?;
    if verified_header != header {
        return Err(BackupError::IntegrityMismatch);
    }
    drop(verified_config);
    drop(verified_database);

    fs::hard_link(&partial.path, path).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            BackupError::TargetExists(path.to_path_buf())
        } else {
            BackupError::Io(error)
        }
    })?;
    FileSync::sync_directory(directory)?;
    Ok(header)
}

fn encrypt_to_writer<W: Write>(
    output: W,
    header: &BackupHeader,
    config: &[u8],
    database: &[u8],
    recipient: &dyn age::Recipient,
) -> Result<W, BackupError> {
    if header.format_version != BACKUP_FORMAT_VERSION
        || database.len() as u64 != header.database_bytes
        || config.len() as u64 != header.config_bytes
        || database.len() > MAX_BACKUP_SNAPSHOT_BYTES
        || config.len() > super::format::MAX_BACKUP_CONFIG_BYTES
        || header.database_sha256 != <[u8; 32]>::from(Sha256::digest(database))
        || header.config_sha256 != <[u8; 32]>::from(Sha256::digest(config))
    {
        return Err(BackupError::IntegrityMismatch);
    }
    let encryptor = Encryptor::with_recipients(std::iter::once(recipient))
        .map_err(|error| BackupError::Age(error.to_string()))?;
    let age_writer = encryptor.wrap_output(output)?;
    let mut encoder = zstd::stream::Encoder::new(age_writer, 3)?;
    write_payload(&mut encoder, header, config, database)?;
    let age_writer = encoder.finish()?;
    age_writer.finish().map_err(BackupError::Io)
}

pub(crate) fn validate_backup_directory(directory: &Path) -> Result<(), BackupError> {
    let metadata = fs::symlink_metadata(directory)?;
    let process_metadata = fs::metadata("/proc/self")?;
    if !metadata.file_type().is_dir()
        || metadata.uid() != process_metadata.uid()
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(BackupError::UnsafeDirectory(directory.to_path_buf()));
    }
    Ok(())
}

fn validate_passphrase(passphrase: &SecretString) -> Result<(), BackupError> {
    let bytes = passphrase.expose_secret().len();
    if !(12..=MAX_PASSPHRASE_BYTES).contains(&bytes) {
        return Err(BackupError::WeakPassphrase);
    }
    Ok(())
}

struct PartialFile {
    path: PathBuf,
    file: Option<fs::File>,
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn create_partial_file(directory: &Path) -> Result<PartialFile, BackupError> {
    for _ in 0..16 {
        let sequence = PARTIAL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".backup-{}-{sequence}.partial", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                return Ok(PartialFile {
                    path,
                    file: Some(file),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(BackupError::Io(error)),
        }
    }
    Err(BackupError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot allocate a unique encrypted backup partial file",
    )))
}

struct FileSync;

impl FileSync {
    fn sync_directory(directory: &Path) -> Result<(), BackupError> {
        fs::File::open(directory)?.sync_all()?;
        Ok(())
    }
}
