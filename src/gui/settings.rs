use std::path::PathBuf;

use crate::config::settings::{AppSettings, SettingsValidationError, ThemePreference};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsForm {
    pub global_shortcut: String,
    pub automatic_startup: bool,
    pub recording_enabled: bool,
    pub max_history_entries: u32,
    pub max_entry_bytes: usize,
    pub max_history_bytes: u64,
    pub retention_days: u16,
    pub automatic_cleaning: bool,
    pub automatic_backup: bool,
    pub backup_frequency_days: u16,
    pub backup_retention: u8,
    pub backup_storage_bytes: u64,
    pub backup_location: String,
    pub excluded_applications: String,
    pub respect_sensitive_hints: bool,
    pub theme: ThemePreference,
}

impl SettingsForm {
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            global_shortcut: settings.global_shortcut.clone(),
            automatic_startup: settings.automatic_startup,
            recording_enabled: settings.recording_enabled,
            max_history_entries: settings.max_history_entries,
            max_entry_bytes: settings.max_entry_bytes,
            max_history_bytes: settings.max_history_bytes,
            retention_days: settings.retention_days,
            automatic_cleaning: settings.automatic_cleaning,
            automatic_backup: settings.automatic_backup,
            backup_frequency_days: settings.backup_frequency_days,
            backup_retention: settings.backup_retention,
            backup_storage_bytes: settings.backup_storage_bytes,
            backup_location: settings
                .backup_location
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            excluded_applications: settings.excluded_applications.join(", "),
            respect_sensitive_hints: settings.respect_sensitive_hints,
            theme: settings.theme.clone(),
        }
    }

    pub fn into_settings(self) -> Result<AppSettings, SettingsValidationError> {
        let backup_location = match self.backup_location.trim() {
            "" | "default" => None,
            path => Some(PathBuf::from(path)),
        };
        let excluded_applications = self
            .excluded_applications
            .split(',')
            .map(str::trim)
            .filter(|application| !application.is_empty())
            .map(str::to_owned)
            .collect();
        let settings = AppSettings {
            global_shortcut: self.global_shortcut,
            automatic_startup: self.automatic_startup,
            recording_enabled: self.recording_enabled,
            max_history_entries: self.max_history_entries,
            max_entry_bytes: self.max_entry_bytes,
            max_history_bytes: self.max_history_bytes,
            retention_days: self.retention_days,
            automatic_cleaning: self.automatic_cleaning,
            automatic_backup: self.automatic_backup,
            backup_frequency_days: self.backup_frequency_days,
            backup_retention: self.backup_retention,
            backup_storage_bytes: self.backup_storage_bytes,
            backup_location,
            excluded_applications,
            respect_sensitive_hints: self.respect_sensitive_hints,
            theme: self.theme,
        };
        settings.validate()?;
        Ok(settings)
    }
}
