use std::os::unix::fs::PermissionsExt;

use age::pq::Identity;
use age::secrecy::SecretString;
use linux_clipboard_manager::backup::BackupManager;
use linux_clipboard_manager::backup::format::BackupHeader;
use linux_clipboard_manager::backup::writer::{
    decrypt_backup, decrypt_backup_with_passphrase, decrypt_snapshot,
    decrypt_snapshot_with_passphrase, encrypt_backup, encrypt_snapshot,
    encrypt_snapshot_with_passphrase, write_verified_backup, write_verified_backup_with_passphrase,
};
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::SettingsStore;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::protocol::{IpcSecret, Request};
use tempfile::{TempDir, tempdir};

const SNAPSHOT_TEXT: &str = "synthetic WAL backup entry with unicode café";

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn snapshot_includes_wal_entries() {
    let directory = private_tempdir();
    let mut store = HistoryStore::open(&directory.path().join("history.db")).unwrap();
    store.save_text(SNAPSHOT_TEXT, 123).unwrap();

    let snapshot = store.snapshot_bytes().unwrap();

    assert_eq!(&snapshot[..16], b"SQLite format 3\0");
    assert_eq!((snapshot[18], snapshot[19]), (1, 1));
    assert!(contains_bytes(&snapshot, SNAPSHOT_TEXT.as_bytes()));
}

#[test]
fn encrypted_backup_round_trips_config_and_history() {
    let identity = Identity::generate();
    let recipient = identity.to_public();
    let database = b"synthetic sqlite snapshot";
    let config = b"global_shortcut = \"Super+Shift+V\"";

    let encrypted = encrypt_backup(database, config, 3, 123_456, &recipient).unwrap();
    let (header, decrypted_config, decrypted_database) =
        decrypt_backup(&encrypted, &identity).unwrap();

    assert_eq!(header.format_version, 1);
    assert_eq!(header.schema_version, 3);
    assert_eq!(header.created_at, 123_456);
    assert_eq!(decrypted_config, config);
    assert_eq!(decrypted_database, database);
}

#[test]
fn wrong_identity_is_rejected() {
    let identity = Identity::generate();
    let wrong_identity = Identity::generate();
    let encrypted = encrypt_snapshot(b"synthetic backup", 3, 100, &identity.to_public()).unwrap();

    assert!(decrypt_snapshot(&encrypted, &wrong_identity).is_err());
}

#[test]
fn corrupt_ciphertext_is_rejected() {
    let identity = Identity::generate();
    let mut encrypted =
        encrypt_snapshot(b"synthetic backup", 3, 100, &identity.to_public()).unwrap();
    let last = encrypted.last_mut().unwrap();
    *last ^= 0x40;

    assert!(decrypt_snapshot(&encrypted, &identity).is_err());
}

#[test]
fn passphrase_request_debug_is_redacted() {
    let passphrase = "synthetic private passphrase";
    let request = Request::CreateBackup {
        passphrase: Some(IpcSecret::new(passphrase.to_owned())),
    };
    let debug = format!("{request:?}");

    assert!(!debug.contains(passphrase));
    assert!(debug.contains("REDACTED"));
}

#[test]
fn passphrase_backup_round_trips() {
    let passphrase = SecretString::from("synthetic safe backup passphrase".to_owned());
    let plaintext = b"synthetic passphrase backup snapshot";
    let encrypted =
        encrypt_snapshot_with_passphrase(plaintext, 3, 100, passphrase.clone()).unwrap();

    let (_, decrypted) = decrypt_snapshot_with_passphrase(&encrypted, passphrase).unwrap();

    assert_eq!(decrypted, plaintext);
}

fn scrypt_work_factor(encrypted: &[u8]) -> String {
    let header_end = encrypted
        .windows(4)
        .position(|window| window == b"\n---")
        .expect("age header terminator");
    let header = std::str::from_utf8(&encrypted[..header_end]).unwrap();
    let stanza = header
        .lines()
        .find(|line| line.starts_with("-> scrypt "))
        .expect("scrypt stanza");
    stanza.split(' ').nth(3).unwrap().to_owned()
}

#[test]
fn passphrase_backups_use_fixed_bounded_scrypt_work_factor() {
    // age calibrates scrypt to ~1 s by default, so peak memory (2^log_n KiB)
    // varied between 32 MiB and 1 GiB across runs on the same host.
    let passphrase = SecretString::from("synthetic safe backup passphrase".to_owned());
    let encrypted = encrypt_snapshot_with_passphrase(
        b"synthetic passphrase backup snapshot",
        3,
        100,
        passphrase.clone(),
    )
    .unwrap();
    assert_eq!(scrypt_work_factor(&encrypted), "18");

    let directory = private_tempdir();
    let path = directory.path().join("backup-100.age");
    write_verified_backup_with_passphrase(
        &path,
        b"synthetic passphrase backup snapshot".to_vec(),
        Vec::new(),
        3,
        100,
        passphrase,
    )
    .unwrap();
    assert_eq!(scrypt_work_factor(&std::fs::read(&path).unwrap()), "18");
}

#[test]
fn passphrase_backup_rejects_wrong_passphrase() {
    let encrypted = encrypt_snapshot_with_passphrase(
        b"synthetic passphrase backup snapshot",
        3,
        100,
        SecretString::from("first synthetic passphrase".to_owned()),
    )
    .unwrap();

    assert!(
        decrypt_snapshot_with_passphrase(
            &encrypted,
            SecretString::from("different synthetic passphrase".to_owned())
        )
        .is_err()
    );
}

#[test]
fn manual_backup_manager_includes_history_and_config() {
    let data_home = private_tempdir();
    let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let mut store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
    store.save_text(SNAPSHOT_TEXT, 123).unwrap();
    drop(store);
    let store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 8).unwrap();

    let config_home = private_tempdir();
    let config_directory = ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
    let settings = SettingsStore::open(&config_directory).unwrap();
    let backup_directory = private_tempdir();
    let manager = BackupManager::new(backup_directory.path().to_path_buf());
    let passphrase = SecretString::from("synthetic safe backup passphrase".to_owned());

    let receipt = manager
        .create(&history, &settings, Some(passphrase.clone()))
        .unwrap();
    let encrypted = std::fs::read(backup_directory.path().join(receipt.file_name)).unwrap();
    let (header, config, database) =
        decrypt_backup_with_passphrase(&encrypted, passphrase).unwrap();

    assert_eq!(
        header.schema_version,
        linux_clipboard_manager::history::migrations::CURRENT_SCHEMA_VERSION
    );
    assert!(contains_bytes(&config, b"global_shortcut"));
    assert!(contains_bytes(&database, SNAPSHOT_TEXT.as_bytes()));
    history.shutdown().unwrap();
    worker.join().unwrap();
}

#[test]
fn verified_backup_is_private_and_contains_no_plaintext_file() {
    let directory = private_tempdir();
    let identity = Identity::generate();
    let path = directory.path().join("backup-001.age");
    let snapshot = b"synthetic database plaintext sentinel";

    let config = b"synthetic settings configuration";
    let header: BackupHeader = write_verified_backup(
        &path,
        snapshot.to_vec(),
        config.to_vec(),
        3,
        100,
        &identity.to_public(),
        &identity,
    )
    .unwrap();

    assert_eq!(header.database_bytes, snapshot.len() as u64);
    assert_eq!(header.config_bytes, config.len() as u64);
    let mode = std::fs::symlink_metadata(&path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    let encrypted = std::fs::read(path).unwrap();
    assert!(!contains_bytes(&encrypted, snapshot));
    assert!(!contains_bytes(&encrypted, config));
}

#[test]
fn missing_backup_directory_creates_no_partial_file() {
    let directory = private_tempdir();
    let identity = Identity::generate();
    let path = directory.path().join("missing/backup.age");

    assert!(
        write_verified_backup(
            &path,
            b"synthetic".to_vec(),
            b"synthetic config".to_vec(),
            3,
            100,
            &identity.to_public(),
            &identity,
        )
        .is_err()
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn existing_backup_is_not_overwritten() {
    let directory = private_tempdir();
    let identity = Identity::generate();
    let path = directory.path().join("backup.age");
    let existing = b"synthetic existing backup";
    std::fs::write(&path, existing).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

    assert!(
        write_verified_backup(
            &path,
            b"new synthetic backup".to_vec(),
            b"synthetic config".to_vec(),
            3,
            101,
            &identity.to_public(),
            &identity,
        )
        .is_err()
    );

    assert_eq!(std::fs::read(path).unwrap(), existing);
}
