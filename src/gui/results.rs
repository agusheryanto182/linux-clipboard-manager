use crate::history::EntrySummary;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiResult {
    pub generation: u64,
    pub offset: u32,
    pub limit: u16,
    pub entries: Result<Vec<EntrySummary>, String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchResults {
    generation: u64,
    entries: Vec<EntrySummary>,
    next_offset: u32,
    has_more: bool,
    error: Option<String>,
}

impl SearchResults {
    pub fn begin(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
        self.next_offset = 0;
        self.has_more = true;
        self.error = None;
    }

    pub fn apply(&mut self, result: UiResult) -> bool {
        if result.generation != self.generation {
            return false;
        }
        if result.offset != self.next_offset {
            return false;
        }
        match result.entries {
            Ok(entries) => {
                self.has_more = entries.len() == usize::from(result.limit);
                self.next_offset = self.next_offset.saturating_add(entries.len() as u32);
                self.entries.extend(entries);
            }
            Err(error) => {
                self.has_more = false;
                self.error = Some(error);
            }
        }
        true
    }

    pub fn entries(&self) -> &[EntrySummary] {
        &self.entries
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }

    pub fn next_offset(&self) -> u32 {
        self.next_offset
    }
}
