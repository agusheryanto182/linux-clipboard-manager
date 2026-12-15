use std::os::unix::fs::PermissionsExt;

use age::pq::Identity;
use linux_clipboard_manager::backup::BackupManager;
use linux_clipboard_manager::backup::portable::{PortableEntry, PortableHistory};
use linux_clipboard_manager::backup::writer::write_verified_backup;
use linux_clipboard_manager::history::{HistoryStore, SaveOutcome};
use linux_clipboard_manager::maintenance::limits::Limits;
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn json_round_trip_preserves_unicode_metadata() {
    let portable = PortableHistory::from_entries(
        123_456,
        vec![PortableEntry {
            original_id: 42,
            text: "café 雪\nline two".to_owned(),
            copied_at: 123,
            pinned: true,
        }],
    )
    .unwrap();

    let bytes = portable.to_json().unwrap();
    let decoded = PortableHistory::from_json(&bytes).unwrap();

    assert_eq!(decoded, portable);
}

#[test]
fn malformed_or_oversized_json_is_rejected() {
    assert!(PortableHistory::from_json(b"{invalid").is_err());
    assert!(PortableHistory::from_json(&vec![b' '; PortableHistory::MAX_JSON_BYTES + 1]).is_err());
}

#[test]
fn import_deduplicates_and_honors_limits() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open_with_limits(
        &directory.path().join("history.db"),
        Limits {
            max_entries: 2,
            max_history_bytes: 64,
            ..Limits::default()
        },
    )
    .unwrap();
    let existing = match store.save_text("duplicate synthetic row", 100).unwrap() {
        SaveOutcome::Inserted(id) => id,
        _ => panic!("expected a new synthetic entry"),
    };
    store.set_pinned(existing, true).unwrap();
    let portable = PortableHistory::from_entries(
        500,
        vec![
            PortableEntry {
                original_id: 7,
                text: "duplicate synthetic row".to_owned(),
                copied_at: 200,
                pinned: false,
            },
            PortableEntry {
                original_id: 8,
                text: "new synthetic row".to_owned(),
                copied_at: 300,
                pinned: false,
            },
        ],
    )
    .unwrap();

    let report = store
        .import_portable_json(&portable.to_json().unwrap())
        .unwrap();

    assert_eq!(report.inserted, 1);
    assert_eq!(report.duplicates, 1);
    let entries = store.page(0, 10).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| entry.pinned));
    assert!(
        entries
            .iter()
            .any(|entry| entry.preview == "new synthetic row")
    );
}

#[test]
fn export_preserves_full_text_and_metadata() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    let text = "long synthetic line: café 雪\n".repeat(50);
    let id = match store.save_text(&text, 456).unwrap() {
        SaveOutcome::Inserted(id) => id,
        _ => panic!("expected a new synthetic entry"),
    };
    store.set_pinned(id, true).unwrap();

    let portable = PortableHistory::from_json(&store.export_portable_json(789).unwrap()).unwrap();

    assert_eq!(portable.exported_at, 789);
    assert_eq!(portable.entries.len(), 1);
    assert_eq!(portable.entries[0].original_id, id);
    assert_eq!(portable.entries[0].text, text);
    assert!(portable.entries[0].pinned);
}

#[test]
fn clear_history_removes_only_database_entries() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    store.save_text("synthetic clear row", 100).unwrap();

    assert_eq!(store.clear_all().unwrap(), 1);
    assert!(store.page(0, 10).unwrap().is_empty());
    assert!(directory.path().join("history.db").is_file());
}

#[test]
fn delete_all_removes_only_app_owned_backups() {
    let directory = private_tempdir();
    let manager = BackupManager::new(directory.path().to_path_buf());
    let identity = Identity::generate();
    let recipient = identity.to_public();
    for created_at in [100, 200] {
        write_verified_backup(
            &directory.path().join(format!("backup-{created_at}.age")),
            b"synthetic database".to_vec(),
            b"synthetic config".to_vec(),
            3,
            created_at,
            &recipient,
            &identity,
        )
        .unwrap();
    }
    let unrelated = directory.path().join("notes.txt");
    std::fs::write(&unrelated, b"synthetic unrelated file").unwrap();

    assert_eq!(manager.delete_all_backups().unwrap().removed, 2);
    assert_eq!(
        std::fs::read(unrelated).unwrap(),
        b"synthetic unrelated file"
    );
    assert!(manager.list_backups().unwrap().is_empty());
}

#[test]
fn exported_file_uses_private_permissions() {
    let directory = private_tempdir();
    let path = directory.path().join("history.json");
    let portable = PortableHistory::from_entries(123, Vec::new()).unwrap();
    portable.write_export(&path, true).unwrap();

    let mode = std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}
