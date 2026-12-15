use gtk4::prelude::*;

use linux_clipboard_manager::backup::BackupInfo;
use linux_clipboard_manager::config::settings::{AppSettings, ThemePreference};
use linux_clipboard_manager::gui::settings::SettingsForm;
use linux_clipboard_manager::ipc::protocol::IpcSecret;

pub struct SettingsDialog {
    pub window: gtk4::ApplicationWindow,
    pub save_button: gtk4::Button,
    pub restore_button: gtk4::Button,
    pub delete_all_button: gtk4::Button,
    shortcut: gtk4::Entry,
    automatic_startup: gtk4::CheckButton,
    recording_enabled: gtk4::CheckButton,
    max_history_entries: gtk4::SpinButton,
    max_entry_bytes: gtk4::SpinButton,
    max_history_bytes: gtk4::SpinButton,
    retention_days: gtk4::SpinButton,
    automatic_cleaning: gtk4::CheckButton,
    automatic_backup: gtk4::CheckButton,
    backup_frequency_days: gtk4::SpinButton,
    backup_retention: gtk4::SpinButton,
    backup_storage_bytes: gtk4::SpinButton,
    backup_location: gtk4::Entry,
    excluded_applications: gtk4::Entry,
    respect_sensitive_hints: gtk4::CheckButton,
    theme: gtk4::DropDown,
    status: gtk4::Label,
}

impl SettingsDialog {
    pub fn new(application: &gtk4::Application, parent: &gtk4::ApplicationWindow) -> Self {
        let window = gtk4::ApplicationWindow::builder()
            .application(application)
            .transient_for(parent)
            .modal(true)
            .title("Clipboard Settings")
            .default_width(520)
            .default_height(620)
            .resizable(true)
            .build();
        window.add_css_class("clipboard-window");

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        content.set_margin_top(16);
        content.set_margin_bottom(16);
        content.set_margin_start(16);
        content.set_margin_end(16);

        let shortcut = gtk4::Entry::new();
        let automatic_startup =
            gtk4::CheckButton::with_label("Start automatically at login (preference only)");
        let recording_enabled = gtk4::CheckButton::with_label("Record clipboard changes");
        let max_history_entries = spin_button(1.0, 1_000_000.0, 100.0);
        let max_entry_bytes = spin_button(1.0, 256.0 * 1024.0, 1024.0);
        let max_history_bytes = spin_button(1.0, 1_000_000_000.0, 1024.0 * 1024.0);
        let retention_days = spin_button(1.0, 3_650.0, 1.0);
        let automatic_cleaning =
            gtk4::CheckButton::with_label("Automatically clean expired history");
        let automatic_backup =
            gtk4::CheckButton::with_label("Automatically create encrypted backups");
        automatic_backup.set_sensitive(false);
        automatic_backup.set_tooltip_text(Some("Secure key setup is not available yet"));
        let backup_frequency_days = spin_button(1.0, 365.0, 1.0);
        let backup_retention = spin_button(1.0, 100.0, 1.0);
        let backup_storage_bytes = spin_button(1.0, 10_000_000_000.0, 1024.0 * 1024.0);
        let backup_location = gtk4::Entry::new();
        backup_location.set_placeholder_text(Some("Default XDG backup directory"));
        let excluded_applications = gtk4::Entry::new();
        excluded_applications.set_placeholder_text(Some("Comma-separated WM_CLASS names"));
        excluded_applications.set_tooltip_text(Some(
            "Best-effort on X11; source application identity may be unavailable.",
        ));
        let respect_sensitive_hints =
            gtk4::CheckButton::with_label("Respect sensitive clipboard hints where available");
        respect_sensitive_hints.set_sensitive(false);
        respect_sensitive_hints.set_active(true);
        respect_sensitive_hints.set_tooltip_text(Some(
            "The current X11 backend has no reliable universal sensitive-content hint.",
        ));
        let theme = gtk4::DropDown::from_strings(&["Catppuccin Mocha", "System"]);

        let grid = gtk4::Grid::new();
        grid.set_column_spacing(12);
        grid.set_row_spacing(8);
        attach_row(&grid, 0, "Global shortcut", &shortcut);
        grid.attach(&automatic_startup, 0, 1, 2, 1);
        grid.attach(&recording_enabled, 0, 2, 2, 1);
        attach_row(&grid, 3, "Maximum entries", &max_history_entries);
        attach_row(&grid, 4, "Maximum item bytes", &max_entry_bytes);
        attach_row(&grid, 5, "Logical history bytes", &max_history_bytes);
        attach_row(&grid, 6, "Retention days", &retention_days);
        grid.attach(&automatic_cleaning, 0, 7, 2, 1);
        grid.attach(&automatic_backup, 0, 8, 2, 1);
        attach_row(&grid, 9, "Backup frequency (days)", &backup_frequency_days);
        attach_row(&grid, 10, "Retained backups", &backup_retention);
        attach_row(&grid, 11, "Backup storage bytes", &backup_storage_bytes);
        attach_row(&grid, 12, "Backup location", &backup_location);
        attach_row(&grid, 13, "Excluded applications", &excluded_applications);
        grid.attach(&respect_sensitive_hints, 0, 14, 2, 1);
        attach_row(&grid, 15, "Theme", &theme);

        let scroll = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .child(&grid)
            .build();
        content.append(&scroll);
        let status = gtk4::Label::new(Some("Settings are stored locally."));
        status.set_xalign(0.0);
        content.append(&status);
        let save_button = gtk4::Button::with_label("Save settings");
        save_button.add_css_class("recording-control");
        save_button.set_sensitive(false);
        content.append(&save_button);
        let restore_button = gtk4::Button::with_label("List or restore backups…");
        content.append(&restore_button);
        let delete_all_button = gtk4::Button::with_label("Delete all history and backups…");
        content.append(&delete_all_button);
        window.set_child(Some(&content));

        Self {
            window,
            save_button,
            restore_button,
            delete_all_button,
            shortcut,
            automatic_startup,
            recording_enabled,
            max_history_entries,
            max_entry_bytes,
            max_history_bytes,
            retention_days,
            automatic_cleaning,
            automatic_backup,
            backup_frequency_days,
            backup_retention,
            backup_storage_bytes,
            backup_location,
            excluded_applications,
            respect_sensitive_hints,
            theme,
            status,
        }
    }

    pub fn load(&self, settings: &AppSettings) {
        let form = SettingsForm::from_settings(settings);
        self.shortcut.set_text(&form.global_shortcut);
        self.automatic_startup.set_active(form.automatic_startup);
        self.recording_enabled.set_active(form.recording_enabled);
        self.max_history_entries
            .set_value(f64::from(form.max_history_entries));
        self.max_entry_bytes.set_value(form.max_entry_bytes as f64);
        self.max_history_bytes
            .set_value(form.max_history_bytes as f64);
        self.retention_days
            .set_value(f64::from(form.retention_days));
        self.automatic_cleaning.set_active(form.automatic_cleaning);
        self.automatic_backup.set_active(form.automatic_backup);
        self.backup_frequency_days
            .set_value(f64::from(form.backup_frequency_days));
        self.backup_retention
            .set_value(f64::from(form.backup_retention));
        self.backup_storage_bytes
            .set_value(form.backup_storage_bytes as f64);
        self.backup_location.set_text(&form.backup_location);
        self.excluded_applications
            .set_text(&form.excluded_applications);
        self.respect_sensitive_hints
            .set_active(form.respect_sensitive_hints);
        self.theme.set_selected(match form.theme {
            ThemePreference::Mocha => 0,
            ThemePreference::System => 1,
        });
    }

    pub fn to_settings(
        &self,
    ) -> Result<AppSettings, linux_clipboard_manager::config::settings::SettingsValidationError>
    {
        SettingsForm {
            global_shortcut: self.shortcut.text().to_string(),
            automatic_startup: self.automatic_startup.is_active(),
            recording_enabled: self.recording_enabled.is_active(),
            max_history_entries: self.max_history_entries.value_as_int().max(0) as u32,
            max_entry_bytes: self.max_entry_bytes.value_as_int().max(0) as usize,
            max_history_bytes: self.max_history_bytes.value().max(0.0) as u64,
            retention_days: self.retention_days.value_as_int().max(0) as u16,
            automatic_cleaning: self.automatic_cleaning.is_active(),
            automatic_backup: self.automatic_backup.is_active(),
            backup_frequency_days: self.backup_frequency_days.value_as_int().max(0) as u16,
            backup_retention: self.backup_retention.value_as_int().max(0) as u8,
            backup_storage_bytes: self.backup_storage_bytes.value().max(0.0) as u64,
            backup_location: self.backup_location.text().to_string(),
            excluded_applications: self.excluded_applications.text().to_string(),
            respect_sensitive_hints: self.respect_sensitive_hints.is_active(),
            theme: match self.theme.selected() {
                1 => ThemePreference::System,
                _ => ThemePreference::Mocha,
            },
        }
        .into_settings()
    }

    pub fn set_status(&self, message: &str) {
        self.status.set_text(message);
    }

    pub fn set_save_enabled(&self, enabled: bool) {
        self.save_button.set_sensitive(enabled);
    }
}

pub struct BackupRestoreDialog {
    pub window: gtk4::ApplicationWindow,
    pub restore_button: gtk4::Button,
    list: gtk4::ListBox,
    passphrase: gtk4::PasswordEntry,
    confirm: gtk4::CheckButton,
    status: gtk4::Label,
}

pub struct DeleteAllDataDialog {
    pub window: gtk4::ApplicationWindow,
    pub delete_button: gtk4::Button,
    confirm: gtk4::CheckButton,
    status: gtk4::Label,
}

impl DeleteAllDataDialog {
    pub fn new(application: &gtk4::Application, parent: &gtk4::ApplicationWindow) -> Self {
        let window = gtk4::ApplicationWindow::builder()
            .application(application)
            .transient_for(parent)
            .modal(true)
            .title("Delete Clipboard Data")
            .default_width(420)
            .default_height(220)
            .resizable(false)
            .build();
        window.add_css_class("clipboard-window");
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        content.set_margin_top(16);
        content.set_margin_bottom(16);
        content.set_margin_start(16);
        content.set_margin_end(16);
        content.append(&gtk4::Label::new(Some(
            "This permanently removes all history entries and application-owned backups. It does not guarantee forensic erasure from SSDs or filesystems.",
        )));
        let confirm =
            gtk4::CheckButton::with_label("I understand this deletes history and backups");
        content.append(&confirm);
        let status = gtk4::Label::new(Some("Confirmation is required."));
        status.set_xalign(0.0);
        content.append(&status);
        let delete_button = gtk4::Button::with_label("Delete all data");
        delete_button.set_sensitive(false);
        delete_button.add_css_class("recording-control");
        content.append(&delete_button);
        window.set_child(Some(&content));

        let delete_weak = delete_button.downgrade();
        confirm.connect_toggled(move |confirm| {
            if let Some(button) = delete_weak.upgrade() {
                button.set_sensitive(confirm.is_active());
            }
        });

        Self {
            window,
            delete_button,
            confirm,
            status,
        }
    }

    pub fn confirmed(&self) -> bool {
        self.confirm.is_active()
    }

    pub fn clear_confirmation(&self) {
        self.confirm.set_active(false);
    }

    pub fn set_status(&self, message: &str) {
        self.status.set_text(message);
    }

    pub fn set_delete_enabled(&self, enabled: bool) {
        self.delete_button
            .set_sensitive(enabled && self.confirmed());
    }
}

impl BackupRestoreDialog {
    pub fn new(application: &gtk4::Application, parent: &gtk4::ApplicationWindow) -> Self {
        let window = gtk4::ApplicationWindow::builder()
            .application(application)
            .transient_for(parent)
            .modal(true)
            .title("Restore Clipboard Backup")
            .default_width(480)
            .default_height(420)
            .resizable(true)
            .build();
        window.add_css_class("clipboard-window");

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        content.set_margin_top(16);
        content.set_margin_bottom(16);
        content.set_margin_start(16);
        content.set_margin_end(16);
        content.append(&gtk4::Label::new(Some(
            "Restoring replaces current history and settings. A recovery backup is created first.",
        )));
        let list = gtk4::ListBox::new();
        list.set_selection_mode(gtk4::SelectionMode::Single);
        list.set_placeholder(Some(&gtk4::Label::new(Some("No local backups found"))));
        let scroll = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build();
        content.append(&scroll);
        let passphrase = gtk4::PasswordEntry::new();
        passphrase.set_placeholder_text(Some("Optional age scrypt passphrase"));
        passphrase.set_tooltip_text(Some(
            "Leave blank to use the Secret Service identity. The value is not saved.",
        ));
        content.append(&passphrase);
        let confirm = gtk4::CheckButton::with_label(
            "I understand this replaces current history and settings",
        );
        content.append(&confirm);
        let status = gtk4::Label::new(Some("Backup listing has not been loaded."));
        status.set_xalign(0.0);
        content.append(&status);
        let restore_button = gtk4::Button::with_label("Restore selected backup");
        restore_button.set_sensitive(false);
        restore_button.add_css_class("recording-control");
        content.append(&restore_button);
        window.set_child(Some(&content));

        let list_weak = list.downgrade();
        let button_weak = restore_button.downgrade();
        confirm.connect_toggled(move |confirm| {
            let selected = list_weak
                .upgrade()
                .is_some_and(|list| list.selected_row().is_some());
            if let Some(button) = button_weak.upgrade() {
                button.set_sensitive(confirm.is_active() && selected);
            }
        });
        let confirm_weak = confirm.downgrade();
        let button_weak = restore_button.downgrade();
        list.connect_row_selected(move |_, row| {
            let confirmed = confirm_weak
                .upgrade()
                .is_some_and(|confirm| confirm.is_active());
            if let Some(button) = button_weak.upgrade() {
                button.set_sensitive(confirmed && row.is_some());
            }
        });

        Self {
            window,
            restore_button,
            list,
            passphrase,
            confirm,
            status,
        }
    }

    pub fn set_backups(&self, backups: &[BackupInfo]) {
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for backup in backups {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&backup.file_name);
            let label = gtk4::Label::new(Some(&format!(
                "{} — {} bytes — {}",
                backup.file_name, backup.bytes, backup.created_at
            )));
            label.set_xalign(0.0);
            row.set_child(Some(&label));
            self.list.append(&row);
        }
        self.set_status(&format!("{} local backup(s) found", backups.len()));
    }

    pub fn selected_file_name(&self) -> Option<String> {
        self.list
            .selected_row()
            .map(|row| row.widget_name().to_string())
    }

    pub fn is_confirmed(&self) -> bool {
        self.confirm.is_active()
    }

    pub fn passphrase(&self) -> Option<IpcSecret> {
        let value = self.passphrase.text().to_string();
        (!value.is_empty()).then(|| IpcSecret::new(value))
    }

    pub fn clear_passphrase(&self) {
        self.passphrase.set_text("");
    }

    pub fn set_status(&self, message: &str) {
        self.status.set_text(message);
    }

    pub fn set_restore_enabled(&self, enabled: bool) {
        let confirmed = self.confirm.is_active() && self.list.selected_row().is_some();
        self.restore_button.set_sensitive(enabled && confirmed);
    }
}

fn spin_button(minimum: f64, maximum: f64, step: f64) -> gtk4::SpinButton {
    gtk4::SpinButton::with_range(minimum, maximum, step)
}

fn attach_row(grid: &gtk4::Grid, row: i32, title: &str, widget: &impl IsA<gtk4::Widget>) {
    let label = gtk4::Label::new(Some(title));
    label.set_xalign(0.0);
    grid.attach(&label, 0, row, 1, 1);
    grid.attach(widget, 1, row, 1, 1);
}
