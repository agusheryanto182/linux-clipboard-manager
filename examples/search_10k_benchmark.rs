use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use linux_clipboard_manager::history::HistoryStore;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

const ENTRY_COUNT: i64 = 10_000;

fn main() -> Result<(), Box<dyn Error>> {
    let directory = tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let database_path = directory.path().join("history.db");
    drop(HistoryStore::open(&database_path)?);

    let mut connection = Connection::open(&database_path)?;
    let transaction = connection.transaction()?;
    {
        let mut insert = transaction.prepare(
            "INSERT INTO history_entries (text, content_hash, copied_at) VALUES (?1, ?2, ?3)",
        )?;
        for id in 0..ENTRY_COUNT {
            let text = format!(
                "synthetic clipboard entry {id}: source code sample with benchmark marker and unicode café"
            );
            let digest = Sha256::digest(text.as_bytes());
            insert.execute(params![text, digest.as_slice(), id])?;
        }
    }
    transaction.commit()?;
    drop(connection);

    let store = HistoryStore::open(&database_path)?;
    let warmup = store.search("benchmark marker", 0, 20)?;
    assert_eq!(warmup.len(), 20);
    let started_at = Instant::now();
    let results = store.search("benchmark marker", 0, 20)?;
    let elapsed = started_at.elapsed();
    assert_eq!(results.len(), 20);
    println!(
        "10,000 synthetic entries: 20 paged search results in {} µs (50 ms target: {}).",
        elapsed.as_micros(),
        if elapsed < Duration::from_millis(50) {
            "met"
        } else {
            "not met"
        }
    );
    Ok(())
}
