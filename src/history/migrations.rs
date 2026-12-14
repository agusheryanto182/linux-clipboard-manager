//! Versioned SQLite history migrations.

use rusqlite::{Connection, TransactionBehavior};

use super::HistoryError;

pub const CURRENT_SCHEMA_VERSION: i64 = 1;

pub fn migrate(connection: &mut Connection) -> Result<(), HistoryError> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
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
        CURRENT_SCHEMA_VERSION => Ok(()),
        unsupported => Err(HistoryError::UnsupportedSchema(unsupported)),
    }
}
