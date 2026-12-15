//! GTK-independent popup selection state.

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
