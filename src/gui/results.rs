use crate::history::EntrySummary;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiResult {
    pub generation: u64,
    pub entries: Result<Vec<EntrySummary>, String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchResults {
    generation: u64,
    entries: Vec<EntrySummary>,
    error: Option<String>,
}

impl SearchResults {
    pub fn begin(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
        self.error = None;
    }

    pub fn apply(&mut self, result: UiResult) -> bool {
        if result.generation != self.generation {
            return false;
        }
        match result.entries {
            Ok(entries) => self.entries = entries,
            Err(error) => self.error = Some(error),
        }
        true
    }

    pub fn entries(&self) -> &[EntrySummary] {
        &self.entries
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
