//! SQLite history operations.

use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Cursor};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backup::portable::{
    MAX_PORTABLE_ENTRIES, MAX_PORTABLE_JSON_BYTES, PortableEntry, PortableError, PortableHistory,
    PortableImportReport,
};
use crate::maintenance::cleaner::MaintenanceReport;
use crate::maintenance::limits::{
    Limits, MAX_BACKUP_SNAPSHOT_BYTES, MAX_PAGE_SIZE, MAX_PREVIEW_BYTES, MAX_SEARCH_QUERY_BYTES,
    StorageUsage,
};
use rusqlite::backup::Backup;
use rusqlite::{Connection, MAIN_DB, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::HistoryError;
use super::migrations;
use super::model::{Entry, EntrySummary, MAX_ENTRY_BYTES, SaveOutcome};

const DATABASE_FILE_MODE: u32 = 0o600;
const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

pub struct HistoryStore {
    connection: Connection,
    path: PathBuf,
    owner_uid: u32,
    limits: Limits,
}

impl HistoryStore {
    pub fn open(path: &Path) -> Result<Self, HistoryError> {
        Self::open_with_limits(path, Limits::default())
    }

    pub fn open_with_limits(path: &Path, limits: Limits) -> Result<Self, HistoryError> {
        if !limits.is_valid() {
            return Err(HistoryError::InvalidLimits);
        }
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
        Ok(Self {
            connection,
            path: path.to_path_buf(),
            owner_uid: parent_metadata.uid(),
            limits,
        })
    }

    pub fn save_text(&mut self, text: &str, copied_at: i64) -> Result<SaveOutcome, HistoryError> {
        if text.is_empty() {
            return Err(HistoryError::EmptyText);
        }
        let bytes = text.len();
        if bytes > self.limits.max_entry_bytes {
            return Err(HistoryError::EntryTooLarge {
                bytes,
                max: self.limits.max_entry_bytes,
            });
        }
        let additional_bytes = i64::try_from(bytes).map_err(|_| HistoryError::InvalidLimits)?;
        if additional_bytes as u64 > self.limits.max_history_bytes {
            return Err(HistoryError::ItemExceedsHistoryBudget {
                bytes,
                max: self.limits.max_history_bytes,
            });
        }

        let digest = content_digest(text);
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let duplicate_id = {
            let mut statement = transaction.prepare(
                "SELECT id, text FROM history_entries WHERE content_hash = ?1 ORDER BY copy_order DESC, id DESC",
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
            let copy_order = next_copy_order(&transaction)?;
            transaction.execute(
                "UPDATE history_entries SET copied_at = ?1, copy_order = ?2 WHERE id = ?3",
                params![copied_at, copy_order, id],
            )?;
            enforce_storage_limits(
                &transaction,
                0,
                0,
                self.limits.max_entries,
                self.limits.max_history_bytes,
            )?;
            transaction.commit()?;
            return Ok(SaveOutcome::Duplicate(id));
        }

        enforce_storage_limits(
            &transaction,
            1,
            additional_bytes,
            self.limits.max_entries,
            self.limits.max_history_bytes,
        )?;

        let copy_order = next_copy_order(&transaction)?;
        transaction.execute(
            "INSERT INTO history_entries (text, content_hash, copied_at, copy_order)
             VALUES (?1, ?2, ?3, ?4)",
            params![text, digest.as_slice(), copied_at, copy_order],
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

    pub fn export_portable_json(&self, exported_at: i64) -> Result<Vec<u8>, HistoryError> {
        let usage = self.storage_usage()?;
        if usage.entry_count > MAX_PORTABLE_ENTRIES as u64 {
            return Err(HistoryError::InvalidPortableData);
        }
        if usage.logical_text_bytes > MAX_PORTABLE_JSON_BYTES as u64 {
            return Err(HistoryError::SnapshotTooLarge {
                bytes: usage.logical_text_bytes,
                max: MAX_PORTABLE_JSON_BYTES,
            });
        }
        let mut statement = self.connection.prepare(
            "SELECT id, text, copied_at, pinned
             FROM history_entries ORDER BY copy_order DESC, id DESC",
        )?;
        let mut rows = statement.query([])?;
        let mut entries = Vec::with_capacity(usage.entry_count as usize);
        while let Some(row) = rows.next()? {
            entries.push(PortableEntry {
                original_id: row.get(0)?,
                text: row.get(1)?,
                copied_at: row.get(2)?,
                pinned: row.get(3)?,
            });
        }
        PortableHistory::from_entries(exported_at, entries)
            .and_then(|history| history.to_json())
            .map_err(map_portable_error)
    }

    pub fn export_portable_history(
        &self,
        exported_at: i64,
    ) -> Result<PortableHistory, HistoryError> {
        let json = self.export_portable_json(exported_at)?;
        PortableHistory::from_json(&json).map_err(map_portable_error)
    }

    pub fn import_portable_history(
        &mut self,
        portable: &PortableHistory,
    ) -> Result<PortableImportReport, HistoryError> {
        portable.validate().map_err(map_portable_error)?;
        for entry in &portable.entries {
            if entry.text.len() > self.limits.max_entry_bytes {
                return Err(HistoryError::EntryTooLarge {
                    bytes: entry.text.len(),
                    max: self.limits.max_entry_bytes,
                });
            }
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut report = PortableImportReport::default();
        for entry in portable.entries.iter().rev() {
            let digest = content_digest(&entry.text);
            let duplicate = {
                let mut statement = transaction.prepare(
                    "SELECT id, text, copied_at, pinned
                     FROM history_entries WHERE content_hash = ?1
                     ORDER BY copy_order DESC, id DESC",
                )?;
                let mut rows = statement.query(params![digest.as_slice()])?;
                let mut duplicate = None;
                while let Some(row) = rows.next()? {
                    let id: i64 = row.get(0)?;
                    let text: String = row.get(1)?;
                    if text == entry.text {
                        duplicate = Some((id, row.get::<_, i64>(2)?, row.get::<_, bool>(3)?));
                        break;
                    }
                }
                duplicate
            };
            if let Some((id, copied_at, pinned)) = duplicate {
                let merged_copied_at = copied_at.max(entry.copied_at);
                let merged_pinned = pinned || entry.pinned;
                if merged_copied_at != copied_at || merged_pinned != pinned {
                    let copy_order = next_copy_order(&transaction)?;
                    transaction.execute(
                        "UPDATE history_entries
                         SET copied_at = ?1, pinned = ?2, copy_order = ?3 WHERE id = ?4",
                        params![merged_copied_at, merged_pinned, copy_order, id],
                    )?;
                }
                report.duplicates += 1;
                continue;
            }
            let additional_bytes =
                i64::try_from(entry.text.len()).map_err(|_| HistoryError::InvalidLimits)?;
            enforce_storage_limits(
                &transaction,
                1,
                additional_bytes,
                self.limits.max_entries,
                self.limits.max_history_bytes,
            )?;
            let copy_order = next_copy_order(&transaction)?;
            transaction.execute(
                "INSERT INTO history_entries
                 (text, content_hash, copied_at, pinned, copy_order)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    entry.text,
                    digest.as_slice(),
                    entry.copied_at,
                    entry.pinned,
                    copy_order
                ],
            )?;
            report.inserted += 1;
        }
        transaction.commit()?;
        Ok(report)
    }

    pub fn import_portable_json(
        &mut self,
        bytes: &[u8],
    ) -> Result<PortableImportReport, HistoryError> {
        let portable = PortableHistory::from_json(bytes).map_err(map_portable_error)?;
        for entry in &portable.entries {
            if entry.text.len() > self.limits.max_entry_bytes {
                return Err(HistoryError::EntryTooLarge {
                    bytes: entry.text.len(),
                    max: self.limits.max_entry_bytes,
                });
            }
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut report = PortableImportReport::default();
        for entry in portable.entries.iter().rev() {
            let digest = content_digest(&entry.text);
            let duplicate = {
                let mut statement = transaction.prepare(
                    "SELECT id, text, copied_at, pinned
                     FROM history_entries WHERE content_hash = ?1
                     ORDER BY copy_order DESC, id DESC",
                )?;
                let mut rows = statement.query(params![digest.as_slice()])?;
                let mut duplicate = None;
                while let Some(row) = rows.next()? {
                    let id: i64 = row.get(0)?;
                    let existing_text: String = row.get(1)?;
                    if existing_text == entry.text {
                        duplicate = Some((id, row.get::<_, i64>(2)?, row.get::<_, bool>(3)?));
                        break;
                    }
                }
                duplicate
            };
            if let Some((id, copied_at, pinned)) = duplicate {
                let merged_copied_at = copied_at.max(entry.copied_at);
                let merged_pinned = pinned || entry.pinned;
                if merged_copied_at != copied_at || merged_pinned != pinned {
                    let copy_order = next_copy_order(&transaction)?;
                    transaction.execute(
                        "UPDATE history_entries
                         SET copied_at = ?1, pinned = ?2, copy_order = ?3
                         WHERE id = ?4",
                        params![merged_copied_at, merged_pinned, copy_order, id],
                    )?;
                }
                report.duplicates += 1;
                continue;
            }
            let additional_bytes =
                i64::try_from(entry.text.len()).map_err(|_| HistoryError::InvalidLimits)?;
            enforce_storage_limits(
                &transaction,
                1,
                additional_bytes,
                self.limits.max_entries,
                self.limits.max_history_bytes,
            )?;
            let copy_order = next_copy_order(&transaction)?;
            transaction.execute(
                "INSERT INTO history_entries
                 (text, content_hash, copied_at, pinned, copy_order)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    entry.text,
                    digest.as_slice(),
                    entry.copied_at,
                    entry.pinned,
                    copy_order
                ],
            )?;
            report.inserted += 1;
        }
        transaction.commit()?;
        Ok(report)
    }

    pub fn clear_all(&mut self) -> Result<u64, HistoryError> {
        self.clear_by_pin_status(None)
    }

    pub fn clear_unpinned(&mut self) -> Result<u64, HistoryError> {
        self.clear_by_pin_status(Some(false))
    }

    fn clear_by_pin_status(&mut self, pinned: Option<bool>) -> Result<u64, HistoryError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count: i64 = match pinned {
            Some(pinned) => transaction.query_row(
                "SELECT count(*) FROM history_entries WHERE pinned = ?1",
                params![pinned],
                |row| row.get(0),
            )?,
            None => transaction
                .query_row("SELECT count(*) FROM history_entries", [], |row| row.get(0))?,
        };
        match pinned {
            Some(pinned) => {
                transaction.execute(
                    "DELETE FROM history_entries WHERE pinned = ?1",
                    params![pinned],
                )?;
            }
            None => {
                transaction.execute("DELETE FROM history_entries", [])?;
            }
        }
        transaction.commit()?;
        if count > 0 {
            let _: (i64, i64, i64) =
                self.connection
                    .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?;
        }
        Ok(count.max(0) as u64)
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

    pub fn get_text(&self, id: i64) -> Result<Option<String>, HistoryError> {
        self.connection
            .query_row(
                "SELECT text FROM history_entries WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(HistoryError::from)
    }

    pub fn list_recent(&self, limit: u16) -> Result<Vec<Entry>, HistoryError> {
        validate_page_limit(limit)?;
        let mut statement = self.connection.prepare(
            "SELECT id, text, copied_at, pinned FROM history_entries ORDER BY copy_order DESC, id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit], entry_from_row)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HistoryError::from)
    }

    pub fn page(&self, offset: u32, limit: u16) -> Result<Vec<EntrySummary>, HistoryError> {
        validate_page_limit(limit)?;
        let mut statement = self.connection.prepare(
            "SELECT id, substr(text, 1, 513), copied_at, pinned
             FROM history_entries
             ORDER BY pinned DESC, copy_order DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = statement.query_map(params![limit, offset], entry_summary_from_row)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HistoryError::from)
    }

    pub fn search(
        &self,
        query: &str,
        offset: u32,
        limit: u16,
    ) -> Result<Vec<EntrySummary>, HistoryError> {
        validate_page_limit(limit)?;
        if query.len() > MAX_SEARCH_QUERY_BYTES {
            return Err(HistoryError::SearchQueryTooLarge {
                bytes: query.len(),
                max: MAX_SEARCH_QUERY_BYTES,
            });
        }
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let mut statement = if query.chars().count() < 3 || query.contains('\0') {
            self.connection.prepare(
                "SELECT id, substr(text, 1, 513), copied_at, pinned
                 FROM history_entries
                 WHERE instr(text, ?1) > 0
                 ORDER BY pinned DESC, copy_order DESC, id DESC
                 LIMIT ?2 OFFSET ?3",
            )?
        } else {
            self.connection.prepare(
                "SELECT id, substr(text, 1, 513), copied_at, pinned
                 FROM history_entries
                 WHERE id IN (
                     SELECT rowid FROM history_fts WHERE history_fts MATCH ?1
                 )
                 ORDER BY pinned DESC, copy_order DESC, id DESC
                 LIMIT ?2 OFFSET ?3",
            )?
        };
        let search_term = if query.chars().count() < 3 || query.contains('\0') {
            query.to_owned()
        } else {
            fts_literal_phrase(query)
        };
        let rows =
            statement.query_map(params![search_term, limit, offset], entry_summary_from_row)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HistoryError::from)
    }

    pub fn storage_usage(&self) -> Result<StorageUsage, HistoryError> {
        let (entry_count, logical_text_bytes): (i64, i64) = self.connection.query_row(
            "SELECT count(*), coalesce(sum(length(CAST(text AS BLOB))), 0)
             FROM history_entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let last_maintenance_at = self.last_maintenance_at()?;
        let wal_path = sidecar_path(&self.path, "-wal");
        let shm_path = sidecar_path(&self.path, "-shm");
        Ok(StorageUsage {
            entry_count: entry_count as u64,
            logical_text_bytes: logical_text_bytes as u64,
            database_bytes: physical_file_size(&self.path, self.owner_uid)?,
            wal_bytes: physical_file_size(&wal_path, self.owner_uid)?,
            shm_bytes: physical_file_size(&shm_path, self.owner_uid)?,
            last_maintenance_at,
        })
    }

    pub fn last_maintenance_at(&self) -> Result<Option<i64>, HistoryError> {
        self.connection
            .query_row(
                "SELECT last_maintenance_at FROM maintenance_state WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(HistoryError::from)
    }

    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, HistoryError> {
        let physical = self.storage_usage()?.physical_bytes();
        if physical > MAX_BACKUP_SNAPSHOT_BYTES as u64 {
            return Err(HistoryError::SnapshotTooLarge {
                bytes: physical,
                max: MAX_BACKUP_SNAPSHOT_BYTES,
            });
        }
        let mut destination = Connection::open_in_memory()?;
        let backup = Backup::new(&self.connection, &mut destination)?;
        backup.run_to_completion(32, Duration::from_millis(5), None)?;
        drop(backup);
        let snapshot = destination.serialize(MAIN_DB)?;
        if snapshot.len() > MAX_BACKUP_SNAPSHOT_BYTES {
            return Err(HistoryError::SnapshotTooLarge {
                bytes: snapshot.len() as u64,
                max: MAX_BACKUP_SNAPSHOT_BYTES,
            });
        }
        let mut snapshot = snapshot.to_vec();
        if snapshot.len() < 20 || &snapshot[..16] != b"SQLite format 3\0" {
            return Err(HistoryError::InvalidSnapshot);
        }
        snapshot[18] = 1;
        snapshot[19] = 1;
        Ok(snapshot)
    }

    pub fn restore_snapshot(
        &mut self,
        database_bytes: &[u8],
        limits: Limits,
    ) -> Result<u64, HistoryError> {
        if database_bytes.len() > MAX_BACKUP_SNAPSHOT_BYTES {
            return Err(HistoryError::SnapshotTooLarge {
                bytes: database_bytes.len() as u64,
                max: MAX_BACKUP_SNAPSHOT_BYTES,
            });
        }
        if !limits.is_valid() {
            return Err(HistoryError::InvalidLimits);
        }
        let mut source = Connection::open_in_memory()
            .map_err(|error| restore_sqlite_error("opening snapshot database", error))?;
        source
            .deserialize_read_exact(
                MAIN_DB,
                Cursor::new(database_bytes),
                database_bytes.len(),
                false,
            )
            .map_err(|error| restore_sqlite_error("deserializing snapshot database", error))?;
        let schema_version: i64 = source
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| restore_sqlite_error("reading snapshot schema", error))?;
        if schema_version != migrations::CURRENT_SCHEMA_VERSION {
            return Err(HistoryError::UnsupportedSchema(schema_version));
        }
        let integrity: String = source
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(|error| restore_sqlite_error("checking snapshot integrity", error))?;
        if integrity != "ok" {
            return Err(HistoryError::InvalidSnapshot);
        }
        validate_snapshot_entries(&source, limits.max_entry_bytes)?;
        ensure_limits_can_preserve_pinned(&source, limits.max_entries, limits.max_history_bytes)?;
        let last_maintenance_at: Option<i64> = source
            .query_row(
                "SELECT last_maintenance_at FROM maintenance_state WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| restore_sqlite_error("reading snapshot maintenance state", error))?;

        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| restore_sqlite_error("starting history replacement", error))?;
        transaction
            .execute("DELETE FROM history_entries", [])
            .map_err(|error| restore_sqlite_error("clearing existing history", error))?;
        {
            let mut select = source
                .prepare(
                    "SELECT id, text, content_hash, copied_at, pinned, copy_order
                 FROM history_entries ORDER BY id ASC",
                )
                .map_err(|error| restore_sqlite_error("reading snapshot entries", error))?;
            let mut rows = select
                .query([])
                .map_err(|error| restore_sqlite_error("querying snapshot entries", error))?;
            loop {
                let Some(row) = rows
                    .next()
                    .map_err(|error| restore_sqlite_error("reading snapshot row", error))?
                else {
                    break;
                };
                transaction
                    .execute(
                        "INSERT INTO history_entries
                     (id, text, content_hash, copied_at, pinned, copy_order)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            row.get::<_, i64>(0).map_err(|error| restore_sqlite_error(
                                "reading snapshot row id",
                                error
                            ))?,
                            row.get::<_, String>(1)
                                .map_err(|error| restore_sqlite_error(
                                    "reading snapshot row text",
                                    error
                                ))?,
                            row.get::<_, Vec<u8>>(2)
                                .map_err(|error| restore_sqlite_error(
                                    "reading snapshot row hash",
                                    error
                                ))?,
                            row.get::<_, i64>(3).map_err(|error| restore_sqlite_error(
                                "reading snapshot timestamp",
                                error
                            ))?,
                            row.get::<_, bool>(4).map_err(|error| restore_sqlite_error(
                                "reading snapshot pin state",
                                error
                            ))?,
                            row.get::<_, i64>(5).map_err(|error| restore_sqlite_error(
                                "reading snapshot order",
                                error
                            ))?
                        ],
                    )
                    .map_err(|error| restore_sqlite_error("inserting restored row", error))?;
            }
        }
        transaction
            .execute(
                "DELETE FROM history_entries
             WHERE pinned = 0 AND length(CAST(text AS BLOB)) > ?1",
                params![limits.max_entry_bytes as i64],
            )
            .map_err(|error| restore_sqlite_error("applying restored item-size limit", error))?;
        transaction
            .execute("DELETE FROM maintenance_state", [])
            .map_err(|error| restore_sqlite_error("replacing maintenance state", error))?;
        if let Some(last_maintenance_at) = last_maintenance_at {
            transaction
                .execute(
                    "INSERT INTO maintenance_state (singleton, last_maintenance_at) VALUES (1, ?1)",
                    params![last_maintenance_at],
                )
                .map_err(|error| restore_sqlite_error("restoring maintenance state", error))?;
        }
        enforce_storage_limits(
            &transaction,
            0,
            0,
            limits.max_entries,
            limits.max_history_bytes,
        )?;
        transaction
            .commit()
            .map_err(|error| restore_sqlite_error("committing history replacement", error))?;
        self.limits = limits;
        let _: (i64, i64, i64) = self
            .connection
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| restore_sqlite_error("checkpointing restored history", error))?;
        Ok(self
            .storage_usage()
            .map_err(|error| match error {
                HistoryError::Sqlite(source) => {
                    restore_sqlite_error("measuring restored history", source)
                }
                other => other,
            })?
            .entry_count)
    }

    pub fn clean(&mut self, now_ms: i64, dry_run: bool) -> Result<MaintenanceReport, HistoryError> {
        let physical_before = self.storage_usage()?;
        let retention_ms = i64::from(self.limits.retention_days).saturating_mul(MILLIS_PER_DAY);
        let expire_before = now_ms.saturating_sub(retention_ms);
        let (expired_count, expired_bytes): (i64, i64) = self.connection.query_row(
            "SELECT count(*), coalesce(sum(length(CAST(text AS BLOB))), 0)
             FROM history_entries
             WHERE pinned = 0 AND copied_at < ?1",
            params![expire_before],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let current_entries = i64::try_from(physical_before.entry_count)
            .map_err(|_| HistoryError::InvalidLimits)?
            .saturating_sub(expired_count);
        let current_bytes = i64::try_from(physical_before.logical_text_bytes)
            .map_err(|_| HistoryError::InvalidLimits)?
            .saturating_sub(expired_bytes);
        let planned_evictions = plan_unpinned_evictions(
            &self.connection,
            expire_before,
            current_entries,
            current_bytes,
            self.limits.max_entries,
            self.limits.max_history_bytes,
        )?;
        let (limit_evicted, limit_evicted_bytes, pinned_blocked) = match planned_evictions {
            Some(entries) => {
                let bytes = entries.iter().map(|(_, bytes)| *bytes).sum::<i64>();
                (entries, bytes, false)
            }
            None => (Vec::new(), 0, true),
        };

        if !dry_run {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute(
                "DELETE FROM history_entries WHERE pinned = 0 AND copied_at < ?1",
                params![expire_before],
            )?;
            for (id, _) in &limit_evicted {
                transaction.execute("DELETE FROM history_entries WHERE id = ?1", params![id])?;
            }
            transaction.execute(
                "INSERT INTO maintenance_state (singleton, last_maintenance_at)
                 VALUES (1, ?1)
                 ON CONFLICT(singleton) DO UPDATE SET last_maintenance_at = excluded.last_maintenance_at",
                params![now_ms],
            )?;
            transaction.commit()?;
            if expired_count != 0 || !limit_evicted.is_empty() {
                let _: (i64, i64, i64) =
                    self.connection
                        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })?;
            }
        }

        let physical_after = if dry_run {
            physical_before
        } else {
            self.storage_usage()?
        };
        let logical_after = if dry_run {
            physical_before
                .logical_text_bytes
                .saturating_sub(u64::try_from(expired_bytes).unwrap_or_default())
                .saturating_sub(u64::try_from(limit_evicted_bytes).unwrap_or_default())
        } else {
            physical_after.logical_text_bytes
        };
        Ok(MaintenanceReport {
            dry_run,
            expired_removed: expired_count as u64,
            limit_evicted: limit_evicted.len() as u64,
            pinned_blocked,
            logical_before: physical_before.logical_text_bytes,
            logical_after,
            physical_before,
            physical_after,
            completed_at: now_ms,
        })
    }

    pub fn update_limits(&mut self, limits: Limits) -> Result<(), HistoryError> {
        if !limits.is_valid() {
            return Err(HistoryError::InvalidLimits);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_limits_can_preserve_pinned(
            &transaction,
            limits.max_entries,
            limits.max_history_bytes,
        )?;
        transaction.commit()?;
        self.limits = limits;
        Ok(())
    }
}

fn validate_page_limit(limit: u16) -> Result<(), HistoryError> {
    if limit > MAX_PAGE_SIZE {
        return Err(HistoryError::ResultLimitExceeded {
            limit,
            max: MAX_PAGE_SIZE,
        });
    }
    Ok(())
}

fn entry_summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EntrySummary> {
    let prefix: String = row.get(1)?;
    Ok(EntrySummary {
        id: row.get(0)?,
        preview: preview_from_prefix(&prefix),
        copied_at: row.get(2)?,
        pinned: row.get(3)?,
    })
}

fn preview_from_prefix(prefix: &str) -> String {
    let mut end = 0;
    for (index, character) in prefix.char_indices() {
        let next = index + character.len_utf8();
        if next > MAX_PREVIEW_BYTES {
            break;
        }
        end = next;
    }
    let mut preview = prefix[..end].to_owned();
    if end < prefix.len() {
        preview.push('…');
    }
    preview
}

fn fts_literal_phrase(query: &str) -> String {
    format!("\"{}\"", query.replace('"', "\"\""))
}

fn enforce_storage_limits(
    transaction: &Transaction<'_>,
    additional_entries: i64,
    additional_bytes: i64,
    max_entries: u32,
    max_history_bytes: u64,
) -> Result<(), HistoryError> {
    let (mut current_entries, mut current_bytes): (i64, i64) = transaction.query_row(
        "SELECT count(*), coalesce(sum(length(CAST(text AS BLOB))), 0)
         FROM history_entries",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let max_entries = i64::from(max_entries);
    let max_history_bytes =
        i64::try_from(max_history_bytes).map_err(|_| HistoryError::InvalidLimits)?;
    let exceeds_limits = |entries: i64, bytes: i64| {
        entries.saturating_add(additional_entries) > max_entries
            || bytes.saturating_add(additional_bytes) > max_history_bytes
    };
    if !exceeds_limits(current_entries, current_bytes) {
        return Ok(());
    }

    let mut statement = transaction.prepare(
        "SELECT id, length(CAST(text AS BLOB))
         FROM history_entries
         WHERE pinned = 0
         ORDER BY copy_order ASC, id ASC",
    )?;
    let mut rows = statement.query([])?;
    let mut evicted_ids = Vec::new();
    while exceeds_limits(current_entries, current_bytes) {
        let Some(row) = rows.next()? else {
            return Err(HistoryError::PinnedCapacityExceeded);
        };
        let id: i64 = row.get(0)?;
        let bytes: i64 = row.get(1)?;
        evicted_ids.push(id);
        current_entries -= 1;
        current_bytes -= bytes;
    }
    drop(rows);
    drop(statement);

    for id in evicted_ids {
        transaction.execute("DELETE FROM history_entries WHERE id = ?1", params![id])?;
    }
    Ok(())
}

fn ensure_limits_can_preserve_pinned(
    connection: &Connection,
    max_entries: u32,
    max_history_bytes: u64,
) -> Result<(), HistoryError> {
    let (mut current_entries, mut current_bytes): (i64, i64) = connection.query_row(
        "SELECT count(*), coalesce(sum(length(CAST(text AS BLOB))), 0)
         FROM history_entries",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let max_entries = i64::from(max_entries);
    let max_history_bytes =
        i64::try_from(max_history_bytes).map_err(|_| HistoryError::InvalidLimits)?;
    let exceeds_limits =
        |entries: i64, bytes: i64| entries > max_entries || bytes > max_history_bytes;
    if !exceeds_limits(current_entries, current_bytes) {
        return Ok(());
    }

    let mut statement = connection.prepare(
        "SELECT length(CAST(text AS BLOB))
         FROM history_entries
         WHERE pinned = 0
         ORDER BY copy_order ASC, id ASC",
    )?;
    let mut rows = statement.query([])?;
    while exceeds_limits(current_entries, current_bytes) {
        let Some(row) = rows.next()? else {
            return Err(HistoryError::PinnedCapacityExceeded);
        };
        let bytes: i64 = row.get(0)?;
        current_entries -= 1;
        current_bytes -= bytes;
    }
    Ok(())
}

fn plan_unpinned_evictions(
    connection: &Connection,
    expire_before: i64,
    mut current_entries: i64,
    mut current_bytes: i64,
    max_entries: u32,
    max_history_bytes: u64,
) -> Result<Option<Vec<(i64, i64)>>, HistoryError> {
    let max_entries = i64::from(max_entries);
    let max_history_bytes =
        i64::try_from(max_history_bytes).map_err(|_| HistoryError::InvalidLimits)?;
    let exceeds_limits =
        |entries: i64, bytes: i64| entries > max_entries || bytes > max_history_bytes;
    if !exceeds_limits(current_entries, current_bytes) {
        return Ok(Some(Vec::new()));
    }

    let mut statement = connection.prepare(
        "SELECT id, length(CAST(text AS BLOB))
         FROM history_entries
         WHERE pinned = 0 AND copied_at >= ?1
         ORDER BY copy_order ASC, id ASC",
    )?;
    let mut rows = statement.query(params![expire_before])?;
    let mut evicted = Vec::new();
    while exceeds_limits(current_entries, current_bytes) {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let id: i64 = row.get(0)?;
        let bytes: i64 = row.get(1)?;
        evicted.push((id, bytes));
        current_entries -= 1;
        current_bytes -= bytes;
    }
    Ok(Some(evicted))
}

fn restore_sqlite_error(stage: &'static str, source: rusqlite::Error) -> HistoryError {
    HistoryError::RestoreSqlite { stage, source }
}

fn validate_snapshot_entries(
    connection: &Connection,
    max_entry_bytes: usize,
) -> Result<(), HistoryError> {
    let mut statement =
        connection.prepare("SELECT text, content_hash, pinned FROM history_entries")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let text: String = row.get(0)?;
        let hash: Vec<u8> = row.get(1)?;
        let pinned: bool = row.get(2)?;
        if text.is_empty()
            || text.len() > MAX_ENTRY_BYTES
            || hash.as_slice() != &content_digest(&text)[..]
        {
            return Err(HistoryError::InvalidSnapshot);
        }
        if pinned && text.len() > max_entry_bytes {
            return Err(HistoryError::PinnedCapacityExceeded);
        }
    }
    Ok(())
}

fn map_portable_error(error: PortableError) -> HistoryError {
    match error {
        PortableError::TooLarge { bytes, max } => HistoryError::SnapshotTooLarge { bytes, max },
        _ => HistoryError::InvalidPortableData,
    }
}

fn sidecar_path(database_path: &Path, suffix: &str) -> PathBuf {
    let mut path = database_path.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}

fn physical_file_size(path: &Path, expected_uid: u32) -> Result<u64, HistoryError> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.file_type().is_file()
                && metadata.uid() == expected_uid
                && metadata.permissions().mode() & 0o077 == 0 =>
        {
            Ok(metadata.len())
        }
        Ok(_) => Err(HistoryError::UnsafePath(path.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(HistoryError::Io(error)),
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

fn next_copy_order(transaction: &Transaction<'_>) -> Result<i64, HistoryError> {
    transaction
        .query_row(
            "SELECT coalesce(max(copy_order), 0) + 1 FROM history_entries",
            [],
            |row| row.get(0),
        )
        .map_err(HistoryError::from)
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
