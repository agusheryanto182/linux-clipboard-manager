//! Versioned SQLite history migrations.

use rusqlite::{Connection, TransactionBehavior};

use super::HistoryError;

pub const CURRENT_SCHEMA_VERSION: i64 = 3;

pub fn migrate(connection: &mut Connection) -> Result<(), HistoryError> {
    let mut version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(HistoryError::UnsupportedSchema(version));
    }
    if version == 0 {
        migrate_to_v1(connection)?;
        version = 1;
    }
    if version == 1 {
        migrate_to_v2(connection)?;
        version = 2;
    }
    if version == 2 {
        migrate_to_v3(connection)?;
    }
    Ok(())
}

fn migrate_to_v1(connection: &mut Connection) -> Result<(), HistoryError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(
        "CREATE TABLE history_entries (
            id INTEGER PRIMARY KEY,
            text TEXT NOT NULL,
            content_hash BLOB NOT NULL,
            copied_at INTEGER NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1))
        );
        CREATE INDEX history_entries_content_hash
            ON history_entries(content_hash);
        CREATE INDEX history_entries_recency
            ON history_entries(copied_at DESC, id DESC);
        PRAGMA user_version = 1;",
    )?;
    transaction.commit()?;
    Ok(())
}

fn migrate_to_v2(connection: &mut Connection) -> Result<(), HistoryError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(
        "ALTER TABLE history_entries
            ADD COLUMN copy_order INTEGER NOT NULL DEFAULT 0;
        WITH ordered_entries AS (
            SELECT id, row_number() OVER (ORDER BY copied_at ASC, id ASC) AS copy_order
            FROM history_entries
        )
        UPDATE history_entries
            SET copy_order = (
                SELECT ordered_entries.copy_order
                FROM ordered_entries
                WHERE ordered_entries.id = history_entries.id
            );
        CREATE INDEX history_entries_copy_order
            ON history_entries(copy_order DESC, id DESC);
        CREATE VIRTUAL TABLE history_fts USING fts5(
            text,
            content='history_entries',
            content_rowid='id',
            tokenize='trigram'
        );
        CREATE TRIGGER history_entries_ai AFTER INSERT ON history_entries BEGIN
            INSERT INTO history_fts(rowid, text) VALUES (new.id, new.text);
        END;
        CREATE TRIGGER history_entries_ad AFTER DELETE ON history_entries BEGIN
            INSERT INTO history_fts(history_fts, rowid, text)
                VALUES ('delete', old.id, old.text);
        END;
        CREATE TRIGGER history_entries_au AFTER UPDATE OF text ON history_entries BEGIN
            INSERT INTO history_fts(history_fts, rowid, text)
                VALUES ('delete', old.id, old.text);
            INSERT INTO history_fts(rowid, text) VALUES (new.id, new.text);
        END;
        INSERT INTO history_fts(history_fts) VALUES ('rebuild');
        PRAGMA user_version = 2;",
    )?;
    transaction.commit()?;
    Ok(())
}

fn migrate_to_v3(connection: &mut Connection) -> Result<(), HistoryError> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(
        "CREATE TABLE maintenance_state (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            last_maintenance_at INTEGER NOT NULL
        );
        PRAGMA user_version = 3;",
    )?;
    transaction.commit()?;
    Ok(())
}
