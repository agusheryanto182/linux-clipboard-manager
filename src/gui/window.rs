use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::error::Error;
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;

use crate::settings_dialog::{BackupRestoreDialog, DeleteAllDataDialog, SettingsDialog};
use linux_clipboard_manager::backup::BackupJobStatus;
use linux_clipboard_manager::config::settings::{AppSettings, ThemePreference};
use linux_clipboard_manager::gui::model::{KeyInput, PopupAction, PopupController};
use linux_clipboard_manager::gui::results::SearchResults;
use linux_clipboard_manager::gui::worker::{GuiWorker, UiAction, UiActionResponse, UiActionTicket};
use linux_clipboard_manager::history::EntrySummary;
use linux_clipboard_manager::ipc::server::runtime_socket_path;

pub const APPLICATION_ID: &str = "io.github.agusheryanto182.LinuxClipboardManager";

pub fn run_gui_toggle() -> Result<(), Box<dyn Error>> {
    let application = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .build();
    let active_window: Rc<RefCell<Option<PopupWindow>>> = Rc::new(RefCell::new(None));
    let window_state = Rc::clone(&active_window);
    application.connect_activate(move |application| {
        let existing_window = window_state
            .borrow()
            .as_ref()
            .map(|popup| popup.window.clone());
        if let Some(window) = existing_window {
            window.close();
            return;
        }

        let window = build_window(application, &window_state);
        let search = window.search.clone();
        window.window.present();
        gtk4::prelude::GtkWindowExt::set_focus(&window.window, Some(&search));
        gtk4::glib::timeout_add_local_once(Duration::from_millis(100), move || {
            search.grab_focus();
        });
        *window_state.borrow_mut() = Some(window);
        if let Some(popup) = window_state.borrow_mut().as_mut() {
            popup.submit_query(String::new());
            popup.submit_action(UiAction::Status);
        }
        let state = Rc::downgrade(&window_state);
        let _ = gtk4::glib::timeout_add_local(Duration::from_millis(25), move || {
            let Some(state) = state.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            let should_close = {
                let mut active_window = state.borrow_mut();
                let Some(popup) = active_window.as_mut() else {
                    return gtk4::glib::ControlFlow::Break;
                };
                popup.poll_results()
            };
            if should_close {
                let window = state.borrow().as_ref().map(|popup| popup.window.clone());
                if let Some(window) = window {
                    window.close();
                }
                return gtk4::glib::ControlFlow::Break;
            }
            gtk4::glib::ControlFlow::Continue
        });
    });

    let _ = application.run_with_args(&["clipboard"]);
    Ok(())
}

struct PopupWindow {
    application: gtk4::Application,
    window: gtk4::ApplicationWindow,
    theme_provider: gtk4::CssProvider,
    search: gtk4::SearchEntry,
    list: gtk4::ListBox,
    status: gtk4::Label,
    recording_status: gtk4::Label,
    preview: gtk4::TextView,
    recording_button: gtk4::Button,
    controller: PopupController,
    results: SearchResults,
    rows: HashMap<i64, gtk4::ListBoxRow>,
    worker: Option<GuiWorker>,
    settings_dialog: Option<SettingsDialog>,
    backup_restore_dialog: Option<BackupRestoreDialog>,
    delete_all_dialog: Option<DeleteAllDataDialog>,
    active_restore_job: Option<u64>,
    pending_actions: HashMap<u64, UiActionTicket>,
    last_query: String,
    query_generation: u64,
    page_in_flight: bool,
    active_window: Weak<RefCell<Option<PopupWindow>>>,
    suppress_row_selection: Rc<Cell<bool>>,
}

impl PopupWindow {
    fn submit_query(&mut self, query: String) {
        self.last_query = query.clone();
        self.page_in_flight = false;
        let Some(worker) = &self.worker else {
            self.status.set_text("Daemon unavailable");
            return;
        };
        match worker.submit_query(query, 0, 20) {
            Ok(generation) => {
                self.query_generation = generation;
                self.page_in_flight = true;
                self.results.begin(generation);
                self.controller.replace_results(&[]);
                self.render_entries(&[]);
                self.preview.buffer().set_text("");
                self.status.set_text("Searching…");
            }
            Err(error) => self.status.set_text(&error.to_string()),
        }
    }

    fn submit_action(&mut self, action: UiAction) {
        let is_settings_load = matches!(&action, UiAction::GetSettings);
        let Some(worker) = &self.worker else {
            self.status.set_text("Daemon unavailable");
            if let Some(dialog) = self.settings_dialog.as_ref() {
                dialog.set_status("Daemon unavailable");
                dialog.set_save_enabled(false);
            }
            if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                dialog.set_status("Daemon unavailable");
                dialog.set_restore_enabled(false);
            }
            return;
        };
        match worker.submit_action(action) {
            Ok(ticket) => {
                self.pending_actions.insert(ticket.id, ticket);
            }
            Err(error) => {
                self.status.set_text(&error.to_string());
                if let Some(dialog) = self.settings_dialog.as_ref() {
                    dialog.set_status(&error.to_string());
                    dialog.set_save_enabled(!is_settings_load);
                }
                if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                    dialog.set_status(&error.to_string());
                    dialog.set_restore_enabled(true);
                }
            }
        }
    }

    fn poll_results(&mut self) -> bool {
        loop {
            let result = self
                .worker
                .as_ref()
                .and_then(|worker| worker.try_take_result());
            let Some(result) = result else {
                break;
            };
            let selected_before_update = self.controller.selected_id();
            let first_page = result.offset == 0;
            if result.generation == self.query_generation {
                self.page_in_flight = false;
            }
            if !self.results.apply(result) {
                continue;
            }
            let entries = self.results.entries().to_vec();
            self.controller
                .replace_results(&entries.iter().map(|entry| entry.id).collect::<Vec<_>>());
            if !first_page && let Some(selected_id) = selected_before_update {
                self.controller.select_id(selected_id);
            }
            self.render_entries(&entries);
            match self.results.error() {
                Some(error) => self.status.set_text(error),
                None if entries.is_empty() => self.status.set_text("No matching entries"),
                None => self.status.set_text(""),
            }
        }

        let completed_actions: Vec<_> = self
            .pending_actions
            .iter_mut()
            .filter_map(|(id, ticket)| {
                ticket
                    .try_take_result()
                    .map(|result| (*id, ticket.action.clone(), result))
            })
            .collect();
        for (id, action, result) in completed_actions {
            self.pending_actions.remove(&id);
            if self.apply_action_result(action, result) {
                return true;
            }
        }
        false
    }

    fn load_next_page(&mut self) {
        if self.page_in_flight || !self.results.has_more() {
            return;
        }
        let Some(worker) = &self.worker else {
            return;
        };
        let offset = self.results.next_offset();
        self.page_in_flight = true;
        if let Err(error) =
            worker.submit_page(self.query_generation, self.last_query.clone(), offset, 20)
        {
            self.page_in_flight = false;
            self.status.set_text(&error.to_string());
        }
    }

    fn apply_action_result(
        &mut self,
        action: UiAction,
        result: Result<UiActionResponse, String>,
    ) -> bool {
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                self.status.set_text(&error);
                if let Some(dialog) = self.settings_dialog.as_ref() {
                    dialog.set_status(&error);
                    if !matches!(&action, UiAction::GetSettings) {
                        dialog.set_save_enabled(true);
                    }
                }
                if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                    dialog.set_status(&error);
                    dialog.set_restore_enabled(true);
                }
                if let Some(dialog) = self.delete_all_dialog.as_ref() {
                    dialog.set_status(&error);
                    dialog.set_delete_enabled(true);
                }
                return false;
            }
        };
        match (action, response) {
            (UiAction::GetText { id }, UiActionResponse::Text(Some(text)))
                if self.controller.selected_id() == Some(id) =>
            {
                self.preview.buffer().set_text(&text);
            }
            (UiAction::GetText { id }, UiActionResponse::Text(None))
                if self.controller.selected_id() == Some(id) =>
            {
                self.preview
                    .buffer()
                    .set_text("Entry is no longer available");
            }
            (UiAction::Restore { .. }, UiActionResponse::Ack) => return true,
            (UiAction::Pin { .. } | UiAction::Delete { .. }, UiActionResponse::Changed(true)) => {
                self.submit_query(self.last_query.clone());
            }
            (UiAction::Pin { .. } | UiAction::Delete { .. }, UiActionResponse::Changed(false)) => {
                self.status.set_text("Entry is no longer available");
            }
            (UiAction::Pause, UiActionResponse::Ack) => {
                self.controller.set_recording(false);
                self.update_recording_controls("Recording paused");
            }
            (UiAction::Resume, UiActionResponse::Ack) => {
                self.controller.set_recording(true);
                self.update_recording_controls("Recording");
            }
            (UiAction::Status, UiActionResponse::Recording(state)) => {
                let recording =
                    state == linux_clipboard_manager::ipc::protocol::CaptureState::Recording;
                self.controller.set_recording(recording);
                let message = match state {
                    linux_clipboard_manager::ipc::protocol::CaptureState::Recording => "Recording",
                    linux_clipboard_manager::ipc::protocol::CaptureState::Paused => {
                        "Recording paused"
                    }
                    linux_clipboard_manager::ipc::protocol::CaptureState::Unavailable => {
                        "Capture unavailable"
                    }
                };
                self.update_recording_controls(message);
            }
            (UiAction::GetSettings, UiActionResponse::Settings(settings)) => {
                self.apply_settings(settings, "Settings loaded");
            }
            (UiAction::UpdateSettings { .. }, UiActionResponse::Settings(settings)) => {
                self.apply_settings(settings, "Settings saved");
            }
            (UiAction::ListBackups, UiActionResponse::Backups(backups)) => {
                if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                    dialog.set_backups(&backups);
                }
            }
            (UiAction::RestoreBackup { .. }, UiActionResponse::BackupStarted { job_id }) => {
                self.active_restore_job = Some(job_id);
                if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                    dialog.clear_passphrase();
                    dialog.set_status("Restoring and verifying backup…");
                    dialog.set_restore_enabled(false);
                }
                self.schedule_restore_status_poll(job_id);
            }
            (
                UiAction::BackupStatus { job_id },
                UiActionResponse::BackupStatus {
                    job_id: response_id,
                    status,
                },
            ) if job_id == response_id && self.active_restore_job == Some(job_id) => match status {
                BackupJobStatus::Running => self.schedule_restore_status_poll(job_id),
                BackupJobStatus::Restored(report) => {
                    self.active_restore_job = None;
                    let message = if report.runtime_controls_applied {
                        format!(
                            "Restore complete; recovery snapshot {}",
                            report.recovery_backup
                        )
                    } else {
                        "Restore complete; runtime controls need attention".to_owned()
                    };
                    self.apply_settings(report.settings, &message);
                    if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                        dialog.set_status(&message);
                        dialog.set_restore_enabled(true);
                    }
                    self.submit_query(self.last_query.clone());
                }
                BackupJobStatus::Failed(code) => {
                    self.active_restore_job = None;
                    let message = format!("Restore failed: {code:?}");
                    self.status.set_text(&message);
                    if let Some(dialog) = self.backup_restore_dialog.as_ref() {
                        dialog.set_status(&message);
                        dialog.set_restore_enabled(true);
                    }
                }
                _ => {
                    self.active_restore_job = None;
                    self.status.set_text("Unexpected restore job result");
                }
            },
            (
                UiAction::DeleteAllData,
                UiActionResponse::DataDeleted {
                    history_removed,
                    backups_removed,
                    backups_remaining,
                    recording_paused,
                },
            ) => {
                let message = format!(
                    "Deleted {history_removed} history entries and {backups_removed} backups; {backups_remaining} remain."
                );
                self.status.set_text(&message);
                if let Some(dialog) = self.delete_all_dialog.as_ref() {
                    dialog.set_status(&message);
                    dialog.clear_confirmation();
                }
                if recording_paused {
                    self.controller.set_recording(false);
                    self.update_recording_controls("Recording remains paused");
                } else {
                    self.submit_action(UiAction::Status);
                }
                self.submit_query(String::new());
            }
            _ => self.status.set_text("Unexpected daemon response"),
        }
        false
    }

    fn apply_settings(&mut self, settings: AppSettings, message: &str) {
        self.controller.set_recording(settings.recording_enabled);
        let recording_status = if settings.recording_enabled {
            "Recording"
        } else {
            "Recording paused"
        };
        self.update_recording_controls(recording_status);
        self.apply_theme(&settings.theme);
        if let Some(dialog) = self.settings_dialog.as_ref() {
            dialog.load(&settings);
            dialog.set_status(message);
            dialog.set_save_enabled(true);
        }
    }

    fn apply_theme(&self, theme: &ThemePreference) {
        match theme {
            ThemePreference::Mocha => {
                self.theme_provider
                    .load_from_data(include_str!("theme.css"));
            }
            ThemePreference::System => self.theme_provider.load_from_data(""),
        }
    }

    fn update_recording_controls(&self, status: &str) {
        self.recording_status.set_text(status);
        let label = match self.controller.recording_request() {
            linux_clipboard_manager::ipc::protocol::Request::Pause => "Pause recording",
            linux_clipboard_manager::ipc::protocol::Request::Resume => "Resume recording",
            _ => "Recording controls",
        };
        self.recording_button.set_label(label);
    }

    fn open_settings(&mut self) {
        if let Some(dialog) = self.settings_dialog.as_ref() {
            dialog.window.present();
            dialog.set_status("Loading settings…");
            dialog.set_save_enabled(false);
            self.submit_action(UiAction::GetSettings);
            return;
        }

        let dialog = SettingsDialog::new(&self.application, &self.window);
        let save_button = dialog.save_button.clone();
        let save_state = self.active_window.clone();
        save_button.connect_clicked(move |_| {
            let Some(state) = save_state.upgrade() else {
                return;
            };
            let mut active = state.borrow_mut();
            let Some(popup) = active.as_mut() else {
                return;
            };
            let settings_result = popup
                .settings_dialog
                .as_ref()
                .map(SettingsDialog::to_settings);
            match settings_result {
                Some(Ok(settings)) => {
                    if let Some(dialog) = popup.settings_dialog.as_ref() {
                        dialog.set_status("Saving settings…");
                        dialog.set_save_enabled(false);
                    }
                    popup.submit_action(UiAction::UpdateSettings { settings });
                }
                Some(Err(error)) => {
                    if let Some(dialog) = popup.settings_dialog.as_ref() {
                        dialog.set_status(&error.to_string());
                    }
                }
                None => {}
            }
        });
        let restore_button = dialog.restore_button.clone();
        let restore_state = self.active_window.clone();
        restore_button.connect_clicked(move |_| {
            if let Some(state) = restore_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                popup.open_backup_restore();
            }
        });
        let delete_all_button = dialog.delete_all_button.clone();
        let delete_state = self.active_window.clone();
        delete_all_button.connect_clicked(move |_| {
            if let Some(state) = delete_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                popup.open_delete_all();
            }
        });
        let close_state = self.active_window.clone();
        dialog.window.connect_close_request(move |_| {
            if let Some(state) = close_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                drop(popup.settings_dialog.take());
            }
            gtk4::glib::Propagation::Proceed
        });
        dialog.window.present();
        self.settings_dialog = Some(dialog);
        self.submit_action(UiAction::GetSettings);
    }

    fn open_backup_restore(&mut self) {
        if let Some(dialog) = self.backup_restore_dialog.as_ref() {
            dialog.window.present();
            dialog.set_status("Loading local backups…");
            self.submit_action(UiAction::ListBackups);
            return;
        }
        let parent = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.window.clone())
            .unwrap_or_else(|| self.window.clone());
        let dialog = BackupRestoreDialog::new(&self.application, &parent);
        let restore_button = dialog.restore_button.clone();
        let restore_state = self.active_window.clone();
        restore_button.connect_clicked(move |_| {
            let Some(state) = restore_state.upgrade() else {
                return;
            };
            let mut active = state.borrow_mut();
            let Some(popup) = active.as_mut() else {
                return;
            };
            let request = popup.backup_restore_dialog.as_ref().and_then(|dialog| {
                if !dialog.is_confirmed() {
                    dialog.set_status("Confirm the replacement warning to continue.");
                    return None;
                }
                let Some(file_name) = dialog.selected_file_name() else {
                    dialog.set_status("Select a backup first.");
                    return None;
                };
                Some((file_name, dialog.passphrase()))
            });
            if let Some((file_name, passphrase)) = request {
                if let Some(dialog) = popup.backup_restore_dialog.as_ref() {
                    dialog.clear_passphrase();
                    dialog.set_status("Submitting restore…");
                    dialog.set_restore_enabled(false);
                }
                popup.submit_action(UiAction::RestoreBackup {
                    file_name,
                    passphrase,
                });
            }
        });
        let close_state = self.active_window.clone();
        dialog.window.connect_close_request(move |_| {
            if let Some(state) = close_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                drop(popup.backup_restore_dialog.take());
            }
            gtk4::glib::Propagation::Proceed
        });
        dialog.window.present();
        self.backup_restore_dialog = Some(dialog);
        self.submit_action(UiAction::ListBackups);
    }

    fn open_delete_all(&mut self) {
        if let Some(dialog) = self.delete_all_dialog.as_ref() {
            dialog.window.present();
            return;
        }
        let parent = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.window.clone())
            .unwrap_or_else(|| self.window.clone());
        let dialog = DeleteAllDataDialog::new(&self.application, &parent);
        let delete_button = dialog.delete_button.clone();
        let delete_state = self.active_window.clone();
        delete_button.connect_clicked(move |_| {
            let Some(state) = delete_state.upgrade() else {
                return;
            };
            let mut active = state.borrow_mut();
            let Some(popup) = active.as_mut() else {
                return;
            };
            let confirmed = popup
                .delete_all_dialog
                .as_ref()
                .is_some_and(DeleteAllDataDialog::confirmed);
            if !confirmed {
                if let Some(dialog) = popup.delete_all_dialog.as_ref() {
                    dialog.set_status("Explicit confirmation is required.");
                }
                return;
            }
            if let Some(dialog) = popup.delete_all_dialog.as_ref() {
                dialog.set_status("Deleting history and app-owned backups…");
                dialog.set_delete_enabled(false);
            }
            popup.submit_action(UiAction::DeleteAllData);
        });
        let close_state = self.active_window.clone();
        dialog.window.connect_close_request(move |_| {
            if let Some(state) = close_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                drop(popup.delete_all_dialog.take());
            }
            gtk4::glib::Propagation::Proceed
        });
        dialog.window.present();
        self.delete_all_dialog = Some(dialog);
    }

    fn schedule_restore_status_poll(&self, job_id: u64) {
        let state = self.active_window.clone();
        let _ = gtk4::glib::timeout_add_local_once(Duration::from_millis(200), move || {
            if let Some(state) = state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
                && popup.active_restore_job == Some(job_id)
            {
                popup.submit_action(UiAction::BackupStatus { job_id });
            }
        });
    }

    fn handle_key(&mut self, key: KeyInput) -> PopupAction {
        let action = self.controller.handle_key(key);
        if matches!(key, KeyInput::Up | KeyInput::Down) {
            self.highlight_selected_row();
        }
        action
    }

    fn highlight_selected_row(&mut self) {
        if let Some(id) = self.controller.selected_id()
            && let Some(row) = self.rows.get(&id)
        {
            self.suppress_row_selection.set(true);
            self.list.select_row(Some(row));
            self.suppress_row_selection.set(false);
            self.preview.buffer().set_text("");
            self.submit_action(UiAction::GetText { id });
        }
    }

    fn select_entry(&mut self, id: i64) {
        if self.controller.select_id(id).is_some() {
            self.preview.buffer().set_text("");
            self.submit_action(UiAction::GetText { id });
        }
    }

    fn confirm_delete(&mut self, id: i64) {
        if self.controller.select_id(id).is_none() {
            self.status.set_text("Entry is no longer available");
            return;
        }
        let dialog = gtk4::ApplicationWindow::builder()
            .application(&self.application)
            .transient_for(&self.window)
            .modal(true)
            .title("Delete clipboard item?")
            .default_width(360)
            .resizable(false)
            .build();
        let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        layout.set_margin_top(16);
        layout.set_margin_bottom(16);
        layout.set_margin_start(16);
        layout.set_margin_end(16);
        layout.append(&gtk4::Label::new(Some(
            "Delete this history entry? Copies in existing backups are not removed.",
        )));
        let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cancel = gtk4::Button::with_label("Cancel");
        let delete = gtk4::Button::with_label("Delete");
        buttons.append(&cancel);
        buttons.append(&delete);
        layout.append(&buttons);
        dialog.set_child(Some(&layout));

        let cancel_dialog = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = cancel_dialog.upgrade() {
                dialog.close();
            }
        });
        let state = self.active_window.clone();
        let delete_dialog = dialog.downgrade();
        delete.connect_clicked(move |_| {
            if let Some(state) = state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                match PopupController::delete_request(id, true) {
                    Ok(linux_clipboard_manager::ipc::protocol::Request::Delete { id }) => {
                        popup.submit_action(UiAction::Delete { id })
                    }
                    Ok(_) => popup.status.set_text("Unexpected delete request"),
                    Err(error) => popup.status.set_text(&error.to_string()),
                }
            }
            if let Some(dialog) = delete_dialog.upgrade() {
                dialog.close();
            }
        });
        dialog.present();
    }

    fn render_entries(&mut self, entries: &[EntrySummary]) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.clear();

        let mut current_section = None;
        for entry in entries {
            if current_section != Some(entry.pinned) {
                let section = if entry.pinned { "Pinned" } else { "Recent" };
                let label = gtk4::Label::new(Some(section));
                label.set_xalign(0.0);
                label.add_css_class("clipboard-section-title");
                let row = gtk4::ListBoxRow::new();
                row.set_selectable(false);
                row.set_activatable(false);
                row.set_child(Some(&label));
                self.list.append(&row);
                current_section = Some(entry.pinned);
            }

            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&entry.id.to_string());
            row.add_css_class("clipboard-entry");
            let row_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let content = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let preview = gtk4::Label::new(Some(&entry.preview));
            preview.set_xalign(0.0);
            preview.set_wrap(true);
            preview.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            let copied_at = gtk4::Label::new(Some(&format_relative_time(entry.copied_at)));
            copied_at.set_xalign(0.0);
            copied_at.add_css_class("clipboard-timestamp");
            content.append(&preview);
            content.append(&copied_at);
            row_content.append(&content);
            let pin = gtk4::Button::with_label(if entry.pinned { "Unpin" } else { "Pin" });
            let state = self.active_window.clone();
            let id = entry.id;
            let pinned = entry.pinned;
            pin.connect_clicked(move |_| {
                if let Some(state) = state.upgrade()
                    && let Some(popup) = state.borrow_mut().as_mut()
                    && popup.controller.select_id(id).is_some()
                    && let Some(linux_clipboard_manager::ipc::protocol::Request::Pin {
                        id,
                        pinned,
                    }) = popup.controller.pin_selected(!pinned)
                {
                    popup.submit_action(UiAction::Pin { id, pinned });
                }
            });
            row_content.append(&pin);
            let delete = gtk4::Button::with_label("Delete");
            let state = self.active_window.clone();
            let id = entry.id;
            delete.connect_clicked(move |_| {
                if let Some(state) = state.upgrade()
                    && let Some(popup) = state.borrow_mut().as_mut()
                {
                    popup.confirm_delete(id);
                }
            });
            row_content.append(&delete);
            row.set_child(Some(&row_content));
            self.list.append(&row);
            self.rows.insert(entry.id, row);
        }

        if let Some(id) = self.controller.selected_id()
            && let Some(row) = self.rows.get(&id)
        {
            self.suppress_row_selection.set(true);
            self.list.select_row(Some(row));
            self.suppress_row_selection.set(false);
            self.submit_action(UiAction::GetText { id });
        } else {
            self.preview.buffer().set_text("");
        }
    }
}

fn build_window(
    application: &gtk4::Application,
    active_window: &Rc<RefCell<Option<PopupWindow>>>,
) -> PopupWindow {
    let theme_provider = install_theme();

    let window = gtk4::ApplicationWindow::builder()
        .application(application)
        .title("Clipboard History")
        .default_width(560)
        .default_height(600)
        .resizable(false)
        .decorated(false)
        .build();
    window.add_css_class("clipboard-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.add_css_class("clipboard-content");

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("clipboard-header");
    let title = gtk4::Label::new(Some("Clipboard history"));
    title.add_css_class("clipboard-title");
    title.set_xalign(0.0);
    header.append(&title);

    let recording_status = gtk4::Label::new(Some("Checking recording…"));
    recording_status.add_css_class("recording-status");
    header.append(&recording_status);

    let recording_button = gtk4::Button::with_label("Pause recording");
    recording_button.add_css_class("recording-control");
    header.append(&recording_button);
    let recording_state = Rc::downgrade(active_window);
    recording_button.connect_clicked(move |_| {
        if let Some(state) = recording_state.upgrade()
            && let Some(popup) = state.borrow_mut().as_mut()
        {
            let action = match popup.controller.recording_request() {
                linux_clipboard_manager::ipc::protocol::Request::Pause => UiAction::Pause,
                linux_clipboard_manager::ipc::protocol::Request::Resume => UiAction::Resume,
                _ => return,
            };
            popup.submit_action(action);
        }
    });

    let settings_button = gtk4::Button::with_label("Settings");
    let settings_state = Rc::downgrade(active_window);
    settings_button.connect_clicked(move |_| {
        if let Some(state) = settings_state.upgrade()
            && let Some(popup) = state.borrow_mut().as_mut()
        {
            popup.open_settings();
        }
    });
    header.append(&settings_button);

    let close_button = gtk4::Button::with_label("×");
    close_button.add_css_class("clipboard-close");
    let close_window = window.downgrade();
    close_button.connect_clicked(move |_| {
        if let Some(window) = close_window.upgrade() {
            window.close();
        }
    });
    header.append(&close_button);
    root.append(&header);

    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search clipboard history")
        .build();
    search.add_css_class("clipboard-search");
    root.append(&search);

    let list = gtk4::ListBox::new();
    list.add_css_class("clipboard-list");
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.set_placeholder(Some(&gtk4::Label::new(Some("No clipboard history"))));
    let suppress_row_selection = Rc::new(Cell::new(false));
    let selection_state = Rc::downgrade(active_window);
    let selection_suppression = Rc::clone(&suppress_row_selection);
    list.connect_row_selected(move |_, row| {
        if selection_suppression.get() {
            return;
        }
        let Some(row) = row else {
            return;
        };
        let Ok(id) = row.widget_name().parse::<i64>() else {
            return;
        };
        if let Some(state) = selection_state.upgrade()
            && let Some(popup) = state.borrow_mut().as_mut()
        {
            popup.select_entry(id);
        }
    });
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();
    root.append(&scroll);
    let page_state = Rc::downgrade(active_window);
    scroll
        .vadjustment()
        .connect_value_changed(move |adjustment| {
            if adjustment.value() + adjustment.page_size() >= adjustment.upper() - 48.0
                && let Some(state) = page_state.upgrade()
                && let Some(popup) = state.borrow_mut().as_mut()
            {
                popup.load_next_page();
            }
        });

    let preview = gtk4::TextView::new();
    preview.set_editable(false);
    preview.set_cursor_visible(false);
    preview.set_wrap_mode(gtk4::WrapMode::WordChar);
    preview.set_size_request(-1, 100);
    preview.add_css_class("clipboard-preview");
    root.append(&preview);

    let hints = gtk4::Label::new(Some("Esc Close"));
    hints.add_css_class("clipboard-hints");
    root.append(&hints);
    let status = gtk4::Label::new(Some("Connecting to daemon…"));
    status.set_xalign(0.0);
    status.add_css_class("clipboard-status");
    root.append(&status);
    window.set_child(Some(&root));

    let worker = runtime_socket_path()
        .ok()
        .and_then(|path| GuiWorker::spawn(path).ok());
    if worker.is_none() {
        status.set_text("Daemon unavailable");
    }
    let active_window_weak = Rc::downgrade(active_window);
    search.connect_search_changed(move |search| {
        if let Some(active_window) = active_window_weak.upgrade()
            && let Some(popup) = active_window.borrow_mut().as_mut()
        {
            popup.submit_query(search.text().to_string());
        }
    });
    let key_controller = gtk4::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let close_window = window.downgrade();
    let key_state = Rc::downgrade(active_window);
    key_controller.connect_key_pressed(move |_, key, _, _| {
        let key = match key {
            gtk4::gdk::Key::Up => KeyInput::Up,
            gtk4::gdk::Key::Down => KeyInput::Down,
            gtk4::gdk::Key::Return | gtk4::gdk::Key::KP_Enter => KeyInput::Enter,
            gtk4::gdk::Key::Escape => KeyInput::Escape,
            _ => KeyInput::Other,
        };
        if key == KeyInput::Other {
            return gtk4::glib::Propagation::Proceed;
        }
        let action = {
            let Some(state) = key_state.upgrade() else {
                return gtk4::glib::Propagation::Proceed;
            };
            let mut active = state.borrow_mut();
            let Some(popup) = active.as_mut() else {
                return gtk4::glib::Propagation::Proceed;
            };
            popup.handle_key(key)
        };
        match action {
            PopupAction::Restore(id) => {
                if let Some(state) = key_state.upgrade()
                    && let Some(popup) = state.borrow_mut().as_mut()
                {
                    popup.submit_action(UiAction::Restore { id });
                }
                gtk4::glib::Propagation::Stop
            }
            PopupAction::Close => {
                if let Some(window) = close_window.upgrade() {
                    window.close();
                }
                gtk4::glib::Propagation::Stop
            }
            PopupAction::None => gtk4::glib::Propagation::Stop,
        }
    });
    window.add_controller(key_controller);

    let active_window_weak = Rc::downgrade(active_window);
    window.connect_close_request(move |_| {
        if let Some(active_window) = active_window_weak.upgrade() {
            drop(active_window.borrow_mut().take());
        }
        gtk4::glib::Propagation::Proceed
    });

    PopupWindow {
        application: application.clone(),
        window,
        theme_provider,
        search,
        list,
        status,
        recording_status,
        preview,
        recording_button,
        controller: PopupController::default(),
        results: SearchResults::default(),
        rows: HashMap::new(),
        worker,
        settings_dialog: None,
        backup_restore_dialog: None,
        delete_all_dialog: None,
        active_restore_job: None,
        pending_actions: HashMap::new(),
        last_query: String::new(),
        query_generation: 0,
        page_in_flight: false,
        active_window: Rc::downgrade(active_window),
        suppress_row_selection,
    }
}

fn format_relative_time(copied_at: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let age_seconds = now.saturating_sub(copied_at).max(0) / 1_000;
    match age_seconds {
        0..=59 => "just now".to_owned(),
        60..=3_599 => format!("{}m ago", age_seconds / 60),
        3_600..=86_399 => format!("{}h ago", age_seconds / 3_600),
        _ => format!("{}d ago", age_seconds / 86_400),
    }
}

fn install_theme() -> gtk4::CssProvider {
    let provider = gtk4::CssProvider::new();
    let Some(display) = gtk4::gdk::Display::default() else {
        return provider;
    };
    provider.load_from_data(include_str!("theme.css"));
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    provider
}
