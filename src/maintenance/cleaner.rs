use serde::{Deserialize, Serialize};

use super::limits::StorageUsage;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub dry_run: bool,
    pub expired_removed: u64,
    pub limit_evicted: u64,
    pub pinned_blocked: bool,
    pub logical_before: u64,
    pub logical_after: u64,
    pub physical_before: StorageUsage,
    pub physical_after: StorageUsage,
    pub completed_at: i64,
}
