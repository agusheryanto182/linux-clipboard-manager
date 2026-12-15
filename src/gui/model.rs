//! GTK-independent popup selection state.

use crate::ipc::protocol::Request;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SelectionModel {
    ids: Vec<i64>,
    selected_index: Option<usize>,
}

impl SelectionModel {
    pub fn replace(&mut self, ids: &[i64]) {
        self.ids.clear();
        self.ids.extend_from_slice(ids);
        self.selected_index = (!self.ids.is_empty()).then_some(0);
    }

    pub fn ids(&self) -> &[i64] {
        &self.ids
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selected_index
            .and_then(|index| self.ids.get(index).copied())
    }

    pub fn select_id(&mut self, id: i64) -> Option<i64> {
        let index = self.ids.iter().position(|candidate| *candidate == id)?;
        self.selected_index = Some(index);
        Some(id)
    }

    pub fn move_up(&mut self) -> Option<i64> {
        let index = self.selected_index?;
        self.selected_index = Some(index.saturating_sub(1));
        self.selected_id()
    }

    pub fn move_down(&mut self) -> Option<i64> {
        let index = self.selected_index?;
        self.selected_index = Some((index + 1).min(self.ids.len().saturating_sub(1)));
        self.selected_id()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyInput {
    Up,
    Down,
    Enter,
    Escape,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopupAction {
    None,
    Restore(i64),
    Close,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PopupActionError {
    ConfirmationRequired,
}

impl std::fmt::Display for PopupActionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConfirmationRequired => {
                formatter.write_str("deleting a clipboard entry requires confirmation")
            }
        }
    }
}

impl std::error::Error for PopupActionError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PopupController {
    selection: SelectionModel,
    recording: bool,
}

impl Default for PopupController {
    fn default() -> Self {
        Self {
            selection: SelectionModel::default(),
            recording: true,
        }
    }
}

impl PopupController {
    pub fn replace_results(&mut self, ids: &[i64]) {
        self.selection.replace(ids);
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selection.selected_id()
    }

    pub fn select_id(&mut self, id: i64) -> Option<i64> {
        self.selection.select_id(id)
    }

    pub fn move_selection_up(&mut self) -> Option<i64> {
        self.selection.move_up()
    }

    pub fn move_selection_down(&mut self) -> Option<i64> {
        self.selection.move_down()
    }

    pub fn handle_key(&mut self, key: KeyInput) -> PopupAction {
        match key {
            KeyInput::Up => {
                let _ = self.move_selection_up();
                PopupAction::None
            }
            KeyInput::Down => {
                let _ = self.move_selection_down();
                PopupAction::None
            }
            KeyInput::Enter => self
                .selected_id()
                .map_or(PopupAction::None, PopupAction::Restore),
            KeyInput::Escape => PopupAction::Close,
            KeyInput::Other => PopupAction::None,
        }
    }

    pub fn pin_selected(&self, pinned: bool) -> Option<Request> {
        self.selected_id().map(|id| Request::Pin { id, pinned })
    }

    pub fn delete_selected(&self, confirmed: bool) -> Result<Option<Request>, PopupActionError> {
        match self.selected_id() {
            Some(id) => Self::delete_request(id, confirmed).map(Some),
            None => Ok(None),
        }
    }

    pub fn delete_request(id: i64, confirmed: bool) -> Result<Request, PopupActionError> {
        if confirmed {
            Ok(Request::Delete { id })
        } else {
            Err(PopupActionError::ConfirmationRequired)
        }
    }

    pub fn set_recording(&mut self, recording: bool) {
        self.recording = recording;
    }

    pub fn recording_control_available(&self) -> bool {
        true
    }

    pub fn recording_request(&self) -> Request {
        if self.recording {
            Request::Pause
        } else {
            Request::Resume
        }
    }
}
