use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use linux_clipboard_manager::config::paths::{
    DataPathError, ensure_data_directory, resolve_data_directory,
};
use linux_clipboard_manager::history::{HistoryError, HistoryStore, MAX_ENTRY_BYTES, SaveOutcome};
use rusqlite::Connection;
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn database_path(directory: &TempDir) -> PathBuf {
    directory.path().join("history.db")
}

#[test]
fn data_home_path_has_precedence() {
    let xdg_data_home = Path::new("/tmp/synthetic-xdg-data");
    let home = Path::new("/tmp/synthetic-home");

    let result = resolve_data_directory(Some(xdg_data_home), Some(home)).unwrap();

    assert_eq!(result, xdg_data_home.join("clipboard"));
}

#[test]
fn home_fallback_resolves_xdg_path() {
    let home = Path::new("/tmp/synthetic-home");

    let result = resolve_data_directory(None, Some(home)).unwrap();

    assert_eq!(result, home.join(".local/share/clipboard"));
}

#[test]
fn rejects_relative_data_home() {
    let result = resolve_data_directory(Some(Path::new("relative")), None);

    assert!(matches!(result, Err(DataPathError::RelativePath(_))));
}

#[test]
fn creates_private_app_data_directory() {
    let data_home = private_tempdir();
    let app_directory = data_home.path().join("clipboard");

    let result = ensure_data_directory(&app_directory).unwrap();

    assert_eq!(result, app_directory);
    let metadata = std::fs::symlink_metadata(result).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
}

#[test]
fn rejects_symlink_app_data_directory() {
    let data_home = private_tempdir();
    let real_directory = data_home.path().join("real-data");
    std::fs::create_dir(&real_directory).unwrap();
    let app_directory = data_home.path().join("clipboard");
    std::os::unix::fs::symlink(&real_directory, &app_directory).unwrap();

    let result = ensure_data_directory(&app_directory);

    assert!(matches!(result, Err(DataPathError::UnsafePath(_))));
}

#[test]
fn migration_creates_schema_and_sets_version() {
    let directory = private_tempdir();
    let path = database_path(&directory);
    let store = HistoryStore::open(&path).unwrap();
    drop(store);

    let connection = Connection::open(path).unwrap();
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let table_exists: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'history_entries'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let fts_table_exists: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'history_fts'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(version, 2);
    assert_eq!(table_exists, 1);
    assert_eq!(fts_table_exists, 1);
}

#[test]
fn persists_unicode_multiline_text() {
    let directory = private_tempdir();
    let path = database_path(&directory);
    let text = "  Καλημέρα\nline two\t\n雪  ";
    let id = {
        let mut store = HistoryStore::open(&path).unwrap();
        match store.save_text(text, 1_700_000_000_000).unwrap() {
            SaveOutcome::Inserted(id) => id,
            SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
        }
    };

    let store = HistoryStore::open(&path).unwrap();
    let entry = store.get_entry(id).unwrap().unwrap();

    assert_eq!(entry.text, text);
    assert_eq!(entry.copied_at, 1_700_000_000_000);
}

#[test]
fn database_file_mode_is_0600() {
    let directory = private_tempdir();
    let path = database_path(&directory);
    drop(HistoryStore::open(&path).unwrap());

    let metadata = std::fs::symlink_metadata(path).unwrap();

    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
}

#[test]
fn database_uses_wal_journal_mode() {
    let directory = private_tempdir();
    let path = database_path(&directory);
    drop(HistoryStore::open(&path).unwrap());

    let connection = Connection::open(path).unwrap();
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();

    assert_eq!(journal_mode, "wal");
}

#[test]
fn rejects_symlink_database() {
    let directory = private_tempdir();
    let sentinel = directory.path().join("sentinel.db");
    let database = directory.path().join("history.db");
    std::fs::write(&sentinel, b"synthetic sentinel").unwrap();
    std::os::unix::fs::symlink(&sentinel, &database).unwrap();

    let result = HistoryStore::open(&database);

    assert!(matches!(result, Err(HistoryError::UnsafePath(_))));
    assert_eq!(std::fs::read(sentinel).unwrap(), b"synthetic sentinel");
}

#[test]
fn duplicate_moves_existing_entry_to_top() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();
    let first = store.save_text("first synthetic item", 10).unwrap();
    let second = store.save_text("second synthetic item", 20).unwrap();
    let first_id = match first {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic item was marked duplicate"),
    };
    assert!(matches!(second, SaveOutcome::Inserted(_)));

    let duplicate = store.save_text("first synthetic item", 30).unwrap();
    let recent = store.list_recent(2).unwrap();

    assert_eq!(duplicate, SaveOutcome::Duplicate(first_id));
    assert_eq!(recent[0].id, first_id);
    assert_eq!(recent[0].copied_at, 30);
    assert_eq!(recent[1].text, "second synthetic item");
}

#[test]
fn duplicate_preserves_pin_state() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();
    let id = match store.save_text("pinned synthetic text", 10).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };
    assert!(store.set_pinned(id, true).unwrap());

    assert_eq!(
        store.save_text("pinned synthetic text", 20).unwrap(),
        SaveOutcome::Duplicate(id)
    );
    assert!(store.get_entry(id).unwrap().unwrap().pinned);
}

#[test]
fn stable_ids_survive_reopen() {
    let directory = private_tempdir();
    let path = database_path(&directory);
    let id = match HistoryStore::open(&path)
        .unwrap()
        .save_text("stable synthetic id", 1)
        .unwrap()
    {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };

    let reopened = HistoryStore::open(&path).unwrap();

    assert_eq!(reopened.get_entry(id).unwrap().unwrap().id, id);
}

#[test]
fn rejects_empty_text() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();

    assert!(matches!(
        store.save_text("", 1),
        Err(HistoryError::EmptyText)
    ));
}

#[test]
fn rejects_oversized_text_without_truncating() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();
    let text = "é".repeat(MAX_ENTRY_BYTES / "é".len() + 1);

    assert!(matches!(
        store.save_text(&text, 1),
        Err(HistoryError::EntryTooLarge { .. })
    ));
    assert!(store.list_recent(1).unwrap().is_empty());
}

#[test]
fn accepts_entry_at_exact_byte_limit() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();
    let text = "x".repeat(MAX_ENTRY_BYTES);

    let id = match store.save_text(&text, 1).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };

    assert_eq!(
        store.get_entry(id).unwrap().unwrap().text.len(),
        MAX_ENTRY_BYTES
    );
}

#[test]
fn delete_removes_entry_and_reports_missing() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&database_path(&directory)).unwrap();
    let id = match store.save_text("delete synthetic entry", 1).unwrap() {
        SaveOutcome::Inserted(id) => id,
        SaveOutcome::Duplicate(_) => panic!("first synthetic text was marked duplicate"),
    };

    assert!(store.delete(id).unwrap());
    assert!(store.get_entry(id).unwrap().is_none());
    assert!(!store.delete(id).unwrap());
}

#[test]
fn list_recent_rejects_limit_over_100() {
    let directory = private_tempdir();
    let store = HistoryStore::open(&database_path(&directory)).unwrap();

    assert!(matches!(
        store.list_recent(101),
        Err(HistoryError::ResultLimitExceeded {
            limit: 101,
            max: 100
        })
    ));
}
