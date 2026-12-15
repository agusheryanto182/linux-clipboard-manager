use std::os::unix::fs::PermissionsExt;

use linux_clipboard_manager::history::{HistoryError, HistoryStore};
use linux_clipboard_manager::maintenance::limits::{Limits, StorageUsage};
use tempfile::{TempDir, tempdir};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn open_store(directory: &TempDir, limits: Limits) -> HistoryStore {
    HistoryStore::open_with_limits(&directory.path().join("history.db"), limits).unwrap()
}

#[test]
fn clean_removes_expired_unpinned() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("expired synthetic item", 0).unwrap();
    let pinned = store.save_text("pinned synthetic item", 0).unwrap();
    let pinned_id = match pinned {
        linux_clipboard_manager::history::SaveOutcome::Inserted(id) => id,
        _ => panic!("expected a new synthetic entry"),
    };
    store.set_pinned(pinned_id, true).unwrap();

    let report = store.clean(31 * DAY_MS, false).unwrap();

    assert_eq!(report.expired_removed, 1);
    assert_eq!(store.page(0, 10).unwrap().len(), 1);
    assert!(store.page(0, 10).unwrap()[0].pinned);
}

#[test]
fn dry_run_reports_but_does_not_delete() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    store.save_text("expired synthetic item", 0).unwrap();

    let report = store.clean(31 * DAY_MS, true).unwrap();

    assert!(report.dry_run);
    assert_eq!(report.expired_removed, 1);
    assert_eq!(store.page(0, 10).unwrap().len(), 1);
}

#[test]
fn clean_evicts_oldest_unpinned_for_count_and_bytes() {
    let directory = private_tempdir();
    let mut limits = Limits {
        max_entries: 2,
        ..Limits::default()
    };
    let mut store = open_store(&directory, Limits::default());
    store.save_text("old", 1).unwrap();
    store.save_text("middle", 2).unwrap();
    store.save_text("new", 3).unwrap();
    store.update_limits(limits).unwrap();

    let report = store.clean(0, false).unwrap();
    assert_eq!(report.limit_evicted, 1);
    assert_eq!(
        store
            .page(0, 10)
            .unwrap()
            .iter()
            .map(|entry| entry.preview.as_str())
            .collect::<Vec<_>>(),
        ["new", "middle"]
    );

    limits.max_entries = 10;
    limits.max_history_bytes = 3;
    let byte_directory = private_tempdir();
    let mut store = open_store(&byte_directory, Limits::default());
    store.save_text("a", 1).unwrap();
    store.save_text("bb", 2).unwrap();
    store.save_text("ccc", 3).unwrap();
    store.update_limits(limits).unwrap();
    let report = store.clean(0, false).unwrap();

    assert_eq!(report.limit_evicted, 2);
    assert_eq!(store.page(0, 10).unwrap()[0].preview, "ccc");
}

#[test]
fn clean_reports_pinned_block() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    let first = match store.save_text("pinned one", 1).unwrap() {
        linux_clipboard_manager::history::SaveOutcome::Inserted(id) => id,
        _ => panic!("expected insert"),
    };
    let second = match store.save_text("pinned two", 2).unwrap() {
        linux_clipboard_manager::history::SaveOutcome::Inserted(id) => id,
        _ => panic!("expected insert"),
    };
    store.set_pinned(first, true).unwrap();
    store.set_pinned(second, true).unwrap();
    drop(store);

    let limits = Limits {
        max_entries: 1,
        ..Limits::default()
    };
    let mut store = open_store(&directory, limits);
    let report = store.clean(0, false).unwrap();

    assert!(report.pinned_blocked);
    assert_eq!(report.limit_evicted, 0);
    assert_eq!(store.page(0, 10).unwrap().len(), 2);
}

#[test]
fn storage_reports_logical_and_physical_usage() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    let text = "synthetic storage usage";
    store.save_text(text, 1).unwrap();

    let usage: StorageUsage = store.storage_usage().unwrap();

    assert_eq!(usage.entry_count, 1);
    assert_eq!(usage.logical_text_bytes, text.len() as u64);
    assert!(usage.physical_bytes() >= usage.database_bytes);
}

#[test]
fn pinned_capacity_error_is_preserved_when_limits_cannot_be_met() {
    let directory = private_tempdir();
    let mut store = open_store(&directory, Limits::default());
    for copied_at in [1, 2] {
        if let linux_clipboard_manager::history::SaveOutcome::Inserted(id) = store
            .save_text(&format!("pinned {copied_at}"), copied_at)
            .unwrap()
        {
            store.set_pinned(id, true).unwrap();
        }
    }

    let error = store.update_limits(Limits {
        max_entries: 1,
        ..Limits::default()
    });

    assert!(matches!(error, Err(HistoryError::PinnedCapacityExceeded)));
}
