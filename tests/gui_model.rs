use linux_clipboard_manager::config::settings::{AppSettings, ThemePreference};
use linux_clipboard_manager::gui::model::{
    KeyInput, PopupAction, PopupActionError, PopupController, SelectionModel,
};
use linux_clipboard_manager::gui::settings::SettingsForm;
use linux_clipboard_manager::ipc::protocol::Request;

#[test]
fn empty_results_have_no_selection() {
    let mut model = SelectionModel::default();

    model.replace(&[]);

    assert_eq!(model.selected_id(), None);
}

#[test]
fn refresh_selects_first_result() {
    let mut model = SelectionModel::default();

    model.replace(&[42, 17]);

    assert_eq!(model.selected_id(), Some(42));
}

#[test]
fn move_down_stops_at_last_result() {
    let mut model = SelectionModel::default();
    model.replace(&[10, 20]);

    assert_eq!(model.move_down(), Some(20));
    assert_eq!(model.move_down(), Some(20));
}

#[test]
fn move_up_stops_at_first_result() {
    let mut model = SelectionModel::default();
    model.replace(&[10, 20]);
    model.move_down();

    assert_eq!(model.move_up(), Some(10));
    assert_eq!(model.move_up(), Some(10));
}

#[test]
fn enter_requests_restore_for_selected_id() {
    let mut controller = PopupController::default();
    controller.replace_results(&[42, 17]);

    assert_eq!(
        controller.handle_key(KeyInput::Enter),
        PopupAction::Restore(42)
    );
}

#[test]
fn escape_closes_without_restore() {
    let mut controller = PopupController::default();
    controller.replace_results(&[42]);

    assert_eq!(controller.handle_key(KeyInput::Escape), PopupAction::Close);
}

#[test]
fn pin_action_targets_selected_id() {
    let mut controller = PopupController::default();
    controller.replace_results(&[17, 42]);

    assert_eq!(
        controller.pin_selected(true),
        Some(Request::Pin {
            id: 17,
            pinned: true
        })
    );
}

#[test]
fn delete_requires_confirmation() {
    let mut controller = PopupController::default();
    controller.replace_results(&[42]);

    assert!(matches!(
        controller.delete_selected(false),
        Err(PopupActionError::ConfirmationRequired)
    ));
    assert_eq!(
        controller.delete_selected(true).unwrap(),
        Some(Request::Delete { id: 42 })
    );
}

#[test]
fn delete_confirmation_keeps_original_id_after_results_refresh() {
    let mut controller = PopupController::default();
    controller.replace_results(&[42, 17]);
    let confirmed_id = controller.selected_id().unwrap();

    controller.replace_results(&[99]);

    assert_eq!(
        PopupController::delete_request(confirmed_id, true).unwrap(),
        Request::Delete { id: 42 }
    );
}

#[test]
fn pause_control_remains_available_when_paused() {
    let mut controller = PopupController::default();
    controller.set_recording(false);

    assert!(controller.recording_control_available());
    assert_eq!(controller.recording_request(), Request::Resume);
}

#[test]
fn settings_form_round_trips_config() {
    let settings = AppSettings {
        global_shortcut: "Super+Alt+V".to_owned(),
        automatic_startup: true,
        max_history_entries: 128,
        backup_location: Some(std::path::PathBuf::from("/tmp/clipboard-backups")),
        excluded_applications: vec!["ExampleEditor".to_owned()],
        theme: ThemePreference::System,
        ..AppSettings::default()
    };

    let form = SettingsForm::from_settings(&settings);

    assert_eq!(form.into_settings().unwrap(), settings);
}

#[test]
fn settings_form_rejects_invalid_shortcut() {
    let mut form = SettingsForm::from_settings(&AppSettings::default());
    form.global_shortcut = "not a shortcut".to_owned();

    assert!(form.into_settings().is_err());
}
