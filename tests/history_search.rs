use std::os::unix::fs::PermissionsExt;

use linux_clipboard_manager::history::{
    HistoryError, HistoryStore, MAX_ENTRY_BYTES, SaveOutcome, StorageUsage,
};
use linux_clipboard_manager::maintenance::limits::Limits;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn test_limits(max_entries: u32, max_history_bytes: u64, periodic_cleaning: bool) -> Limits {
    Limits {
        max_entries,
        max_entry_bytes: MAX_ENTRY_BYTES,
        max_history_bytes,
        retention_days: 30,
        periodic_cleaning,
    }
}

fn open_store(directory: &TempDir, limits: Limits) -> HistoryStore {
    HistoryStore::open_with_limits(&directory.path().join("history.db"), limits).unwrap()
}

#[test]
fn v1_database_migrates_to_current_schema() {
    let directory = private_tempdir();
    let path = directory.path().join("history.db");
    drop(HistoryStore::open(&path).unwrap());

    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER history_entries_ai;
             DROP TRIGGER history_entries_ad;
             DROP TRIGGER history_entries_au;
             DROP TABLE history_fts;
             DROP TABLE maintenance_state;
             DROP INDEX history_entries_copy_order;
             ALTER TABLE history_entries DROP COLUMN copy_order;
             PRAGMA user_version = 1;",
        )
        .unwrap();
    let text = "legacy clipboard entry with searchable needle";
    let digest = Sha256::digest(text.as_bytes());
    connection
        .execute(
            "INSERT INTO history_entries (text, content_hash, copied_at) VALUES (?1, ?2, ?3)",
            params![text, digest.as_slice(), 1],
        )
        .unwrap();
    drop(connection);

    let store = HistoryStore::open(&path).unwrap();
    let results = store.search("needle", 0, 10).unwrap();
    drop(store);
    let connection = Connection::open(path).unwrap();
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();

    assert_eq!(version, 3);
    assert_eq!(results.len(), 1);
    assert!(results[0].preview.contains("needle"));
}

#[test]
fn search_finds_substring_inside_word() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("clipboard", 1).unwrap();

    let results = store.search("board", 0, 10).unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].preview, "clipboard");
}

#[test]
fn duplicate_moves_to_top_when_wall_clock_moves_backwards() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("previously copied", 100).unwrap();
    store.save_text("copied later", 200).unwrap();

    store.save_text("previously copied", 50).unwrap();
    let recent = store.page(0, 2).unwrap();

    assert_eq!(recent[0].preview, "previously copied");
    assert_eq!(recent[0].copied_at, 50);
}

#[test]
fn search_handles_unicode() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("synthetic café and snow雪", 1).unwrap();

    let results = store.search("afé", 0, 10).unwrap();

    assert_eq!(results.len(), 1);
    assert!(results[0].preview.contains("café"));
}

#[test]
fn short_query_fallback_finds_substring() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("synthetic alphabet", 1).unwrap();

    let results = store.search("ha", 0, 10).unwrap();

    assert_eq!(results.len(), 1);
}

#[test]
fn query_is_parameterized_and_treated_as_literal_text() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("secret synthetic entry", 1).unwrap();

    let results = store.search("\" OR 1=1 --", 0, 10).unwrap();
    let recent = store.page(0, 10).unwrap();

    assert!(results.is_empty());
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].preview, "secret synthetic entry");
}

#[test]
fn page_is_bounded() {
    let directory = private_tempdir();
    let store = open_store(&directory, Limits::default());

    assert!(matches!(
        store.page(0, 101),
        Err(HistoryError::ResultLimitExceeded {
            limit: 101,
            max: 100
        })
    ));
}

#[test]
fn rejects_search_query_over_4_kib() {
    let directory = private_tempdir();
    let store = open_store(&directory, Limits::default());
    let query = "x".repeat(4 * 1024 + 1);

    assert!(matches!(
        store.search(&query, 0, 10),
        Err(HistoryError::SearchQueryTooLarge { .. })
    ));
}

#[test]
fn count_limit_applies_with_periodic_cleaning_off() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, test_limits(2, 100, false));
    store.save_text("oldest", 1).unwrap();
    store.save_text("middle", 2).unwrap();
    store.save_text("newest", 3).unwrap();

    let recent = store.page(0, 10).unwrap();

    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].preview, "newest");
    assert_eq!(recent[1].preview, "middle");
}

#[test]
fn byte_limit_applies_with_periodic_cleaning_off() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, test_limits(10, 6, false));
    store.save_text("aaa", 1).unwrap();
    store.save_text("bbb", 2).unwrap();
    store.save_text("cc", 3).unwrap();

    let recent = store.page(0, 10).unwrap();
    let usage = store.storage_usage().unwrap();

    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].preview, "cc");
    assert_eq!(recent[1].preview, "bbb");
    assert_eq!(usage.logical_text_bytes, 5);
}

#[test]
fn pinned_rows_are_not_evicted() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, test_limits(2, 100, false));
    let pinned_id = match store.save_text("pinned", 1).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };
    store.set_pinned(pinned_id, true).unwrap();
    store.save_text("old unpinned", 2).unwrap();
    store.save_text("newest", 3).unwrap();

    let recent = store.page(0, 10).unwrap();

    assert_eq!(recent.len(), 2);
    assert!(
        recent
            .iter()
            .any(|entry| entry.id == pinned_id && entry.pinned)
    );
    assert!(recent.iter().any(|entry| entry.preview == "newest"));
    assert!(!recent.iter().any(|entry| entry.preview == "old unpinned"));
}

#[test]
fn pinned_over_budget_rejects_new_capture() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, test_limits(1, 100, false));
    let pinned_id = match store.save_text("pinned", 1).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };
    store.set_pinned(pinned_id, true).unwrap();

    let result = store.save_text("new", 2);

    assert!(matches!(result, Err(HistoryError::PinnedCapacityExceeded)));
    assert_eq!(
        store.get_text(pinned_id).unwrap().as_deref(),
        Some("pinned")
    );
}

#[test]
fn storage_usage_separates_logical_and_physical_bytes() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("é雪", 1).unwrap();

    let usage: StorageUsage = store.storage_usage().unwrap();

    assert_eq!(usage.entry_count, 1);
    assert_eq!(usage.logical_text_bytes, "é雪".len() as u64);
    assert!(usage.database_bytes > 0);
}

#[test]
fn preview_is_bounded_but_full_text_is_preserved() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    let text = "x".repeat(1_000);
    let id = match store.save_text(&text, 1).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };

    let page = store.page(0, 1).unwrap();
    let full_text = store.get_text(id).unwrap().unwrap();

    assert!(page[0].preview.len() <= 515);
    assert_eq!(full_text, text);
}
