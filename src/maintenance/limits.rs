use crate::history::MAX_ENTRY_BYTES;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_ENTRIES: u32 = 10_000;
pub const DEFAULT_MAX_HISTORY_BYTES: u64 = 50 * 1024 * 1024;
pub const DEFAULT_RETENTION_DAYS: u16 = 30;
pub const MAX_PAGE_SIZE: u16 = 100;
pub const MAX_SEARCH_QUERY_BYTES: usize = 4 * 1024;
pub const MAX_PREVIEW_BYTES: usize = 512;
pub const MAX_BACKUP_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_entries: u32,
    pub max_entry_bytes: usize,
    pub max_history_bytes: u64,
    pub retention_days: u16,
    pub periodic_cleaning: bool,
}

impl Limits {
    pub fn is_valid(&self) -> bool {
        self.max_entries > 0
            && self.max_entry_bytes > 0
            && self.max_entry_bytes <= MAX_ENTRY_BYTES
            && self.max_history_bytes > 0
            && self.max_history_bytes <= i64::MAX as u64
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_entry_bytes: MAX_ENTRY_BYTES,
            max_history_bytes: DEFAULT_MAX_HISTORY_BYTES,
            retention_days: DEFAULT_RETENTION_DAYS,
            periodic_cleaning: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StorageUsage {
    pub entry_count: u64,
    pub logical_text_bytes: u64,
    pub database_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub last_maintenance_at: Option<i64>,
}

impl StorageUsage {
    pub fn physical_bytes(self) -> u64 {
        self.database_bytes
            .saturating_add(self.wal_bytes)
            .saturating_add(self.shm_bytes)
    }
}
