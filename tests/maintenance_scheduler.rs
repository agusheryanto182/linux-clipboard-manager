use std::os::unix::fs::PermissionsExt;
use std::thread;

use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::maintenance::limits::Limits;
use linux_clipboard_manager::maintenance::scheduler::{
    MAINTENANCE_INTERVAL_MS, MaintenanceScheduler, automatic_clean_due,
};
use tempfile::{TempDir, tempdir};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn disabled_scheduler_keeps_capture_quotas() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open_with_limits(
        &directory.path().join("history.db"),
        Limits {
            max_entries: 1,
            periodic_cleaning: false,
            ..Limits::default()
        },
    )
    .unwrap();
    store.save_text("old", 1).unwrap();
    store.save_text("new", 2).unwrap();

    let entries = store.page(0, 10).unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].preview, "new");
}

#[test]
fn scheduled_clean_runs_after_interval() {
    let now = DAY_MS * 10;

    assert!(automatic_clean_due(
        true,
        Some(now - MAINTENANCE_INTERVAL_MS),
        now
    ));
    assert!(!automatic_clean_due(true, Some(now - 1), now));
}

#[test]
fn missed_schedule_catches_up_once() {
    let now = DAY_MS * 10;

    assert!(automatic_clean_due(true, None, now));
    assert!(automatic_clean_due(true, Some(0), now));
    assert!(!automatic_clean_due(true, Some(now), now));
}

#[test]
fn manual_clean_works_when_scheduler_disabled() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open_with_limits(
        &directory.path().join("history.db"),
        Limits {
            periodic_cleaning: false,
            ..Limits::default()
        },
    )
    .unwrap();
    store.save_text("expired synthetic row", 0).unwrap();

    let report = store.clean(31 * DAY_MS, false).unwrap();

    assert_eq!(report.expired_removed, 1);
    assert!(store.page(0, 10).unwrap().is_empty());
}

#[test]
fn last_maintenance_persists_across_reopen() {
    let directory = private_tempdir();
    let database = directory.path().join("history.db");
    let mut store = HistoryStore::open(&database).unwrap();
    store.clean(123_456, false).unwrap();
    drop(store);

    let store = HistoryStore::open(&database).unwrap();

    assert_eq!(store.last_maintenance_at().unwrap(), Some(123_456));
}

#[test]
fn shutdown_stops_scheduler() {
    let directory = private_tempdir();
    let store = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 8).unwrap();
    let mut scheduler = MaintenanceScheduler::spawn(history.clone(), false).unwrap();

    scheduler.shutdown();
    history.shutdown().unwrap();
    worker.join().unwrap();
    assert!(scheduler.is_stopped());
}

#[test]
fn settings_toggle_enables_scheduler_catch_up() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    store.save_text("expired synthetic row", 0).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 8).unwrap();
    let mut scheduler = MaintenanceScheduler::spawn(history.clone(), false).unwrap();

    assert_eq!(history.last_maintenance_at().unwrap(), None);
    scheduler.control().set_enabled(true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while history.last_maintenance_at().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "scheduler did not catch up"
        );
        thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(history.page(0, 10).unwrap().is_empty());

    scheduler.shutdown();
    history.shutdown().unwrap();
    worker.join().unwrap();
}
