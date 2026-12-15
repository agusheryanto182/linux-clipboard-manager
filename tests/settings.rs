use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use linux_clipboard_manager::config::paths::{ensure_config_directory, resolve_config_directory};
use linux_clipboard_manager::config::settings::{
    AppSettings, SettingsError, SettingsStore, ThemePreference,
};
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn defaults_match_goal_values() {
    let settings = AppSettings::default();

    assert_eq!(settings.global_shortcut, "Super+Shift+V");
    assert!(!settings.automatic_startup);
    assert!(settings.recording_enabled);
    assert_eq!(settings.max_history_entries, 10_000);
    assert_eq!(settings.max_entry_bytes, 256 * 1024);
    assert_eq!(settings.max_history_bytes, 50 * 1024 * 1024);
    assert_eq!(settings.retention_days, 30);
    assert!(settings.automatic_cleaning);
    assert!(!settings.automatic_backup);
    assert_eq!(settings.backup_frequency_days, 1);
    assert_eq!(settings.backup_retention, 3);
    assert_eq!(settings.backup_storage_bytes, 150 * 1024 * 1024);
    assert_eq!(settings.backup_location, None);
    assert!(settings.excluded_applications.is_empty());
    assert!(settings.respect_sensitive_hints);
    assert_eq!(settings.theme, ThemePreference::Mocha);
}

#[test]
fn rejects_zero_or_oversized_limits() {
    let settings = AppSettings {
        max_history_entries: 0,
        ..AppSettings::default()
    };
    assert!(settings.validate().is_err());

    let settings = AppSettings {
        max_entry_bytes: 256 * 1024 + 1,
        ..AppSettings::default()
    };
    assert!(settings.validate().is_err());

    let settings = AppSettings {
        max_history_bytes: 0,
        ..AppSettings::default()
    };
    assert!(settings.validate().is_err());
}

#[test]
fn rejects_unknown_fields() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let path = config_directory.join("config.toml");
    std::fs::write(&path, "unknown_setting = true\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();

    assert!(matches!(
        store.load_or_default(),
        Err(SettingsError::Parse(_))
    ));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "unknown_setting = true\n"
    );
}

#[test]
fn loads_existing_toml() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();
    let settings = AppSettings {
        recording_enabled: false,
        global_shortcut: "Super+Alt+V".to_owned(),
        ..AppSettings::default()
    };
    store.save_atomic(&settings).unwrap();

    let loaded = store.load_or_default().unwrap();

    assert_eq!(loaded, settings);
}

#[test]
fn missing_settings_return_defaults_without_writing() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();

    assert_eq!(store.load_or_default().unwrap(), AppSettings::default());
    assert!(!config_directory.join("config.toml").exists());
}

#[test]
fn writes_mode_0600() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();
    store.save_atomic(&AppSettings::default()).unwrap();

    let mode = std::fs::symlink_metadata(config_directory.join("config.toml"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn config_directory_is_0700() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();

    let mode = std::fs::symlink_metadata(config_directory)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
}

#[test]
fn writes_atomically_and_reloads() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();
    let settings = AppSettings {
        max_history_entries: 128,
        theme: ThemePreference::System,
        ..AppSettings::default()
    };

    store.save_atomic(&settings).unwrap();

    assert_eq!(store.load_or_default().unwrap(), settings);
    assert_eq!(std::fs::read_dir(config_directory).unwrap().count(), 1);
}

#[test]
fn corrupt_config_is_preserved() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let path = config_directory.join("config.toml");
    let corrupt = b"max_history_entries = [not toml\n";
    std::fs::write(&path, corrupt).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();

    assert!(store.load_or_default().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), corrupt);
}

#[test]
fn config_directory_uses_xdg_and_home_fallback() {
    let directory = private_tempdir();
    assert_eq!(
        resolve_config_directory(Some(directory.path()), None).unwrap(),
        directory.path().join("clipboard")
    );
    assert_eq!(
        resolve_config_directory(None, Some(directory.path())).unwrap(),
        directory.path().join(".config/clipboard")
    );
}

#[test]
fn rejects_symlink_settings_file_without_modifying_target() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let target = directory.path().join("synthetic-config.toml");
    let target_content = b"synthetic target file\n";
    std::fs::write(&target, target_content).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, config_directory.join("config.toml")).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();

    assert!(matches!(
        store.load_or_default(),
        Err(SettingsError::UnsafeFile(_))
    ));
    assert!(matches!(
        store.save_atomic(&AppSettings::default()),
        Err(SettingsError::UnsafeFile(_))
    ));
    assert_eq!(std::fs::read(target).unwrap(), target_content);
}

#[test]
fn rejects_permissive_settings_file() {
    let directory = private_tempdir();
    let config_directory = ensure_config_directory(&directory.path().join("clipboard")).unwrap();
    let path = config_directory.join("config.toml");
    std::fs::write(&path, "recording_enabled = true\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let store = SettingsStore::open(&config_directory).unwrap();

    assert!(matches!(
        store.load_or_default(),
        Err(SettingsError::UnsafeFile(_))
    ));
}

#[test]
fn rejects_relative_config_directory() {
    assert!(resolve_config_directory(Some(Path::new("relative")), None).is_err());
}

#[test]
fn rejects_config_directory_symlink() {
    let directory = private_tempdir();
    let target = directory.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config_directory = directory.path().join("clipboard");
    symlink(target, &config_directory).unwrap();

    assert!(ensure_config_directory(&config_directory).is_err());
}
