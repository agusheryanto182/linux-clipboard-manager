use std::os::unix::fs::PermissionsExt;

use age::secrecy::SecretString;
use linux_clipboard_manager::backup::BackupManager;
use linux_clipboard_manager::backup::restore::BackupCredentials;
use linux_clipboard_manager::backup::writer::write_verified_backup_with_passphrase;
use linux_clipboard_manager::clipboard::transfer::CaptureEvent;
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::{AppSettings, SettingsStore};
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::maintenance::limits::Limits;
use rusqlite::Connection;
use tempfile::{TempDir, tempdir};

const PASSPHRASE: &str = "synthetic restore passphrase";

fn capture(text: &str, observed_at: i64, generation: u64) -> CaptureEvent {
    CaptureEvent {
        owner: 321,
        observed_at,
        generation,
        text: text.to_owned(),
    }
}

struct RestoreFixture {
    _data_home: TempDir,
    _config_home: TempDir,
    _backup_directory: TempDir,
    history: HistoryClient,
    worker: Option<std::thread::JoinHandle<()>>,
    settings: SettingsStore,
    backups: BackupManager,
    backup_file: String,
}

impl RestoreFixture {
    fn new() -> Self {
        let data_home = private_tempdir();
        let config_home = private_tempdir();
        let backup_directory = private_tempdir();
        let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
        let config_directory =
            ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
        let mut history_store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
        history_store
            .save_text("synthetic backup history entry", 100)
            .unwrap();
        let (history, worker) = HistoryClient::spawn(history_store, 16).unwrap();
        let settings = SettingsStore::open(&config_directory).unwrap();
        let backup_settings = AppSettings {
            global_shortcut: "Super+Alt+V".to_owned(),
            ..AppSettings::default()
        };
        settings.save_atomic(&backup_settings).unwrap();
        let backups = BackupManager::new(backup_directory.path().to_path_buf());
        let backup = backups
            .create(
                &history,
                &settings,
                Some(SecretString::from(PASSPHRASE.to_owned())),
            )
            .unwrap();
        history
            .try_capture(capture("current synthetic entry", 200, 1))
            .unwrap();
        history.page(0, 10).unwrap();
        settings
            .save_atomic(&AppSettings {
                global_shortcut: "Super+Ctrl+M".to_owned(),
                ..AppSettings::default()
            })
            .unwrap();
        Self {
            _data_home: data_home,
            _config_home: config_home,
            _backup_directory: backup_directory,
            history,
            worker: Some(worker),
            settings,
            backups,
            backup_file: backup.file_name,
        }
    }

    fn restore(
        &self,
        file_name: &str,
        passphrase: &str,
    ) -> Result<(), linux_clipboard_manager::backup::BackupError> {
        self.backups
            .restore(
                file_name,
                BackupCredentials::Passphrase(SecretString::from(passphrase.to_owned())),
                &self.history,
                &self.settings,
            )
            .map(|_| ())
    }
}

impl Drop for RestoreFixture {
    fn drop(&mut self) {
        let _ = self.history.shutdown();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn restores_valid_history_and_config_with_recovery_snapshot() {
    let fixture = RestoreFixture::new();

    fixture.restore(&fixture.backup_file, PASSPHRASE).unwrap();

    let entries = fixture.history.page(0, 10).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(
        entries[0]
            .preview
            .contains("synthetic backup history entry")
    );
    assert_eq!(
        fixture.settings.load_or_default().unwrap().global_shortcut,
        "Super+Alt+V"
    );
    assert_eq!(fixture.backups.list_backups().unwrap().len(), 2);
}

#[test]
fn wrong_identity_preserves_current_history_and_config() {
    let fixture = RestoreFixture::new();

    assert!(
        fixture
            .restore(&fixture.backup_file, "wrong synthetic passphrase")
            .is_err()
    );
    let entries = fixture.history.page(0, 10).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        fixture.settings.load_or_default().unwrap().global_shortcut,
        "Super+Ctrl+M"
    );
}

#[test]
fn unsafe_backup_path_is_rejected() {
    let fixture = RestoreFixture::new();

    assert!(fixture.restore("../history.db", PASSPHRASE).is_err());
    assert_eq!(fixture.history.page(0, 10).unwrap().len(), 2);
}

#[test]
fn corrupt_backup_preserves_current_history_and_config() {
    let fixture = RestoreFixture::new();
    let path = fixture._backup_directory.path().join(&fixture.backup_file);
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.last_mut().unwrap();
    *last ^= 0x20;
    std::fs::write(path, bytes).unwrap();

    assert!(fixture.restore(&fixture.backup_file, PASSPHRASE).is_err());
    assert_eq!(fixture.history.page(0, 10).unwrap().len(), 2);
    assert_eq!(
        fixture.settings.load_or_default().unwrap().global_shortcut,
        "Super+Ctrl+M"
    );
}

#[test]
fn restore_snapshot_rejection_preserves_existing_history() {
    let directory = private_tempdir();
    let mut history = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    history.save_text("current history stays", 100).unwrap();

    assert!(
        history
            .restore_snapshot(b"not a SQLite database", Limits::default())
            .is_err()
    );
    assert_eq!(history.page(0, 10).unwrap().len(), 1);
    assert_eq!(
        history.page(0, 10).unwrap()[0].preview,
        "current history stays"
    );
}

#[test]
fn interrupted_restore_transaction_preserves_existing_history() {
    let current_directory = private_tempdir();
    let current_path = current_directory.path().join("history.db");
    let mut current = HistoryStore::open(&current_path).unwrap();
    current.save_text("current history stays", 100).unwrap();

    let source_directory = private_tempdir();
    let mut source = HistoryStore::open(&source_directory.path().join("history.db")).unwrap();
    source.save_text("trigger-failure", 200).unwrap();
    let source_snapshot = source.snapshot_bytes().unwrap();
    drop(source);

    let connection = Connection::open(&current_path).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER injected_restore_failure
             BEFORE INSERT ON history_entries
             WHEN NEW.text = 'trigger-failure'
             BEGIN SELECT RAISE(ABORT, 'synthetic restore failure'); END;",
        )
        .unwrap();
    drop(connection);

    assert!(
        current
            .restore_snapshot(&source_snapshot, Limits::default())
            .is_err()
    );
    let entries = current.page(0, 10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].preview, "current history stays");
}

#[test]
fn incompatible_database_schema_is_rejected() {
    let directory = private_tempdir();
    let database = directory.path().join("history.db");
    let store = HistoryStore::open(&database).unwrap();
    let snapshot = store.snapshot_bytes().unwrap();
    drop(store);
    let config_home = private_tempdir();
    let config_directory = ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
    let settings = SettingsStore::open(&config_directory).unwrap();
    let backup_directory = private_tempdir();
    let manager = BackupManager::new(backup_directory.path().to_path_buf());
    let path = backup_directory.path().join("backup-999.age");
    write_verified_backup_with_passphrase(
        &path,
        snapshot,
        settings.serialize().unwrap(),
        999,
        999,
        SecretString::from(PASSPHRASE.to_owned()),
    )
    .unwrap();
    let target_history = HistoryClient::spawn(HistoryStore::open(&database).unwrap(), 8).unwrap();

    assert!(
        manager
            .restore(
                "backup-999.age",
                BackupCredentials::Passphrase(SecretString::from(PASSPHRASE.to_owned())),
                &target_history.0,
                &settings,
            )
            .is_err()
    );
    target_history.0.shutdown().unwrap();
    target_history.1.join().unwrap();
}
