//! Persistent clipboard history entry types.

use serde::{Deserialize, Serialize};

pub const MAX_ENTRY_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub id: i64,
    pub text: String,
    pub copied_at: i64,
    pub pinned: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EntrySummary {
    pub id: i64,
    pub preview: String,
    pub copied_at: i64,
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveOutcome {
    Inserted(i64),
    Duplicate(i64),
}
