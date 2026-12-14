//! SQLite history operations.

use std::fs::{self, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::HistoryError;
use super::migrations;
use super::model::{Entry, MAX_ENTRY_BYTES, SaveOutcome};

const DATABASE_FILE_MODE: u32 = 0o600;
const MAX_RECENT_LIMIT: u16 = 100;

pub struct HistoryStore {
    connection: Connection,
}

impl HistoryStore {
    pub fn open(path: &Path) -> Result<Self, HistoryError> {
        if !path.is_absolute() {
            return Err(HistoryError::UnsafePath(path.to_path_buf()));
        }
        let parent = path
            .parent()
            .ok_or_else(|| HistoryError::UnsafePath(path.to_path_buf()))?;
        let parent_metadata = fs::symlink_metadata(parent)?;
        validate_private_directory(parent, &parent_metadata)?;
        prepare_database_file(path, parent_metadata.uid())?;

        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(2))?;
        let journal_mode: String =
            connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(HistoryError::JournalModeUnavailable);
        }
        connection.execute_batch("PRAGMA foreign_keys=ON;")?;
        migrations::migrate(&mut connection)?;
        Ok(Self { connection })
    }

    pub fn save_text(&mut self, text: &str, copied_at: i64) -> Result<SaveOutcome, HistoryError> {
        if text.is_empty() {
            return Err(HistoryError::EmptyText);
        }
        let bytes = text.len();
        if bytes > MAX_ENTRY_BYTES {
            return Err(HistoryError::EntryTooLarge {
                bytes,
                max: MAX_ENTRY_BYTES,
            });
        }

        let digest = content_digest(text);
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let duplicate_id = {
            let mut statement = transaction.prepare(
                "SELECT id, text FROM history_entries WHERE content_hash = ?1 ORDER BY copied_at DESC, id DESC",
            )?;
            let mut rows = statement.query(params![digest.as_slice()])?;
            let mut duplicate_id = None;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let existing_text: String = row.get(1)?;
                if existing_text == text {
                    duplicate_id = Some(id);
                    break;
                }
            }
            duplicate_id
        };

        if let Some(id) = duplicate_id {
            transaction.execute(
                "UPDATE history_entries SET copied_at = ?1 WHERE id = ?2",
                params![copied_at, id],
            )?;
            transaction.commit()?;
            return Ok(SaveOutcome::Duplicate(id));
        }

        transaction.execute(
            "INSERT INTO history_entries (text, content_hash, copied_at) VALUES (?1, ?2, ?3)",
            params![text, digest.as_slice(), copied_at],
        )?;
        let id = transaction.last_insert_rowid();
        transaction.commit()?;
        Ok(SaveOutcome::Inserted(id))
    }

    pub fn set_pinned(&mut self, id: i64, pinned: bool) -> Result<bool, HistoryError> {
        let changed = self.connection.execute(
            "UPDATE history_entries SET pinned = ?1 WHERE id = ?2",
            params![pinned, id],
        )?;
        Ok(changed != 0)
    }

    pub fn delete(&mut self, id: i64) -> Result<bool, HistoryError> {
        let deleted = self
            .connection
            .execute("DELETE FROM history_entries WHERE id = ?1", params![id])?;
        Ok(deleted != 0)
    }

    pub fn get_entry(&self, id: i64) -> Result<Option<Entry>, HistoryError> {
        self.connection
            .query_row(
                "SELECT id, text, copied_at, pinned FROM history_entries WHERE id = ?1",
                params![id],
                entry_from_row,
            )
            .optional()
            .map_err(HistoryError::from)
    }

    pub fn list_recent(&self, limit: u16) -> Result<Vec<Entry>, HistoryError> {
        if limit > MAX_RECENT_LIMIT {
            return Err(HistoryError::ResultLimitExceeded {
                limit,
                max: MAX_RECENT_LIMIT,
            });
        }
        let mut statement = self.connection.prepare(
            "SELECT id, text, copied_at, pinned FROM history_entries ORDER BY copied_at DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit], entry_from_row)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HistoryError::from)
    }
}

fn entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        text: row.get(1)?,
        copied_at: row.get(2)?,
        pinned: row.get(3)?,
    })
}

fn content_digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

fn validate_private_directory(path: &Path, metadata: &Metadata) -> Result<(), HistoryError> {
    if !metadata.file_type().is_dir() || metadata.permissions().mode() & 0o777 != 0o700 {
        return Err(HistoryError::UnsafePath(path.to_path_buf()));
    }
    Ok(())
}

fn prepare_database_file(path: &Path, expected_uid: u32) -> Result<(), HistoryError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => validate_database_file(path, &metadata, expected_uid),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(DATABASE_FILE_MODE)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(HistoryError::Io(error)),
            }
            let metadata = fs::symlink_metadata(path)?;
            validate_database_file(path, &metadata, expected_uid)
        }
        Err(error) => Err(HistoryError::Io(error)),
    }
}

fn validate_database_file(
    path: &Path,
    metadata: &Metadata,
    expected_uid: u32,
) -> Result<(), HistoryError> {
    if !metadata.file_type().is_file()
        || metadata.uid() != expected_uid
        || metadata.permissions().mode() & 0o777 != DATABASE_FILE_MODE
    {
        return Err(HistoryError::UnsafePath(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use rusqlite::params;
    use sha2::{Digest, Sha256};
    use tempfile::tempdir;

    use super::{HistoryStore, SaveOutcome};

    #[test]
    fn digest_collision_does_not_merge_different_text() {
        let directory = tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.path().join("history.db");
        let mut store = HistoryStore::open(&path).unwrap();
        let incoming_text = "synthetic incoming text";
        let colliding_digest = Sha256::digest(incoming_text.as_bytes());
        store
            .connection
            .execute(
                "INSERT INTO history_entries (text, content_hash, copied_at) VALUES (?1, ?2, ?3)",
                params!["different synthetic text", colliding_digest.as_slice(), 1],
            )
            .unwrap();

        let result = store.save_text(incoming_text, 2).unwrap();
        let rows = store.list_recent(10).unwrap();

        assert!(matches!(result, SaveOutcome::Inserted(_)));
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|entry| entry.text == incoming_text));
        assert!(
            rows.iter()
                .any(|entry| entry.text == "different synthetic text")
        );
    }
}
