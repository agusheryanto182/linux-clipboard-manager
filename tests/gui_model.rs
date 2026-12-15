use linux_clipboard_manager::gui::model::SelectionModel;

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
