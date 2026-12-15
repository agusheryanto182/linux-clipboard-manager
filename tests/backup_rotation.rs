use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use age::pq::Identity;
use linux_clipboard_manager::backup::BackupManager;
use linux_clipboard_manager::backup::manager::{BackupInfo, RotationReport};
use linux_clipboard_manager::backup::writer::write_verified_backup;
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn create_backup(directory: &Path, created_at: i64, data_bytes: usize) -> BackupInfo {
    let identity = Identity::generate();
    let database = vec![b'x'; data_bytes];
    let file_name = format!("backup-{created_at}.age");
    let path = directory.join(&file_name);
    write_verified_backup(
        &path,
        database,
        b"synthetic config".to_vec(),
        3,
        created_at,
        &identity.to_public(),
        &identity,
    )
    .unwrap();
    BackupInfo {
        file_name,
        bytes: std::fs::metadata(path).unwrap().len(),
        created_at,
    }
}

#[test]
fn lists_only_private_regular_backup_files() {
    let directory = private_tempdir();
    create_backup(directory.path(), 100, 64);
    create_backup(directory.path(), 200, 64);
    std::fs::write(directory.path().join("notes.txt"), b"not an app backup").unwrap();
    std::fs::write(
        directory.path().join(".backup-interrupted.partial"),
        b"partial",
    )
    .unwrap();
    symlink(
        directory.path().join("backup-100.age"),
        directory.path().join("backup-300.age"),
    )
    .unwrap();
    let manager = BackupManager::new(directory.path().to_path_buf());

    let backups = manager.list_backups().unwrap();

    assert_eq!(
        backups
            .iter()
            .map(|backup| backup.created_at)
            .collect::<Vec<_>>(),
        [200, 100]
    );
}

#[test]
fn rotation_keeps_newest_retention_count() {
    let directory = private_tempdir();
    let manager = BackupManager::new(directory.path().to_path_buf());
    create_backup(directory.path(), 1, 128);
    create_backup(directory.path(), 2, 128);
    create_backup(directory.path(), 3, 128);
    let newest = create_backup(directory.path(), 4, 128);

    let report: RotationReport = manager.rotate_after_verified(&newest, 3, u64::MAX).unwrap();

    assert_eq!(report.removed, 1);
    assert_eq!(manager.list_backups().unwrap().len(), 3);
    assert!(directory.path().join("backup-4.age").exists());
    assert!(!directory.path().join("backup-1.age").exists());
}

#[test]
fn rotation_respects_storage_budget_and_keeps_newest() {
    let directory = private_tempdir();
    let manager = BackupManager::new(directory.path().to_path_buf());
    create_backup(directory.path(), 1, 4096);
    let second = create_backup(directory.path(), 2, 2048);
    let newest = create_backup(directory.path(), 3, 1024);
    let budget = second.bytes + newest.bytes;

    let report = manager.rotate_after_verified(&newest, 10, budget).unwrap();

    assert_eq!(report.removed, 1);
    assert!(report.total_bytes <= budget);
    assert!(directory.path().join("backup-3.age").exists());
}

#[test]
fn rotation_preserves_newest_when_it_alone_exceeds_budget() {
    let directory = private_tempdir();
    let manager = BackupManager::new(directory.path().to_path_buf());
    let newest = create_backup(directory.path(), 1, 4096);

    let report = manager.rotate_after_verified(&newest, 1, 1).unwrap();

    assert_eq!(report.removed, 0);
    assert!(report.budget_exceeded);
    assert!(directory.path().join("backup-1.age").exists());
}

#[test]
fn rotation_never_removes_unrelated_files() {
    let directory = private_tempdir();
    let manager = BackupManager::new(directory.path().to_path_buf());
    create_backup(directory.path(), 1, 128);
    let newest = create_backup(directory.path(), 2, 128);
    let unrelated = directory.path().join("notes.txt");
    std::fs::write(&unrelated, b"synthetic unrelated file").unwrap();

    manager.rotate_after_verified(&newest, 1, u64::MAX).unwrap();

    assert_eq!(
        std::fs::read(unrelated).unwrap(),
        b"synthetic unrelated file"
    );
}
