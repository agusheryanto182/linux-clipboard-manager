use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::history::HistoryClient;

pub const MAINTENANCE_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
const RETRY_DELAY: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
pub struct MaintenanceControl {
    shared: Arc<SharedState>,
}

pub struct MaintenanceScheduler {
    control: MaintenanceControl,
    worker: Option<JoinHandle<()>>,
}

struct SharedState {
    state: Mutex<SchedulerState>,
    wake: Condvar,
}

#[derive(Default)]
struct SchedulerState {
    enabled: bool,
    run_now: bool,
    stopped: bool,
    retry_after: Option<Instant>,
}

pub fn automatic_clean_due(enabled: bool, last_run_at: Option<i64>, now_ms: i64) -> bool {
    if !enabled {
        return false;
    }
    last_run_at.is_none_or(|last_run| now_ms >= last_run.saturating_add(MAINTENANCE_INTERVAL_MS))
}

impl MaintenanceScheduler {
    pub fn spawn(history: HistoryClient, enabled: bool) -> Result<Self, io::Error> {
        let shared = Arc::new(SharedState {
            state: Mutex::new(SchedulerState {
                enabled,
                run_now: false,
                ..SchedulerState::default()
            }),
            wake: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("clipboard-maintenance".to_owned())
            .spawn(move || scheduler_loop(history, worker_shared))?;
        Ok(Self {
            control: MaintenanceControl { shared },
            worker: Some(worker),
        })
    }

    pub fn control(&self) -> MaintenanceControl {
        self.control.clone()
    }

    pub fn shutdown(&mut self) {
        self.control.shutdown();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.control.lock_state().stopped
    }
}

impl Drop for MaintenanceScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl MaintenanceControl {
    pub fn is_enabled(&self) -> bool {
        self.lock_state().enabled
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.lock_state();
        if enabled && !state.enabled {
            state.run_now = true;
            state.retry_after = None;
        }
        state.enabled = enabled;
        self.shared.wake.notify_one();
    }

    pub fn shutdown(&self) {
        let mut state = self.lock_state();
        state.stopped = true;
        self.shared.wake.notify_all();
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SchedulerState> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn scheduler_loop(history: HistoryClient, shared: Arc<SharedState>) {
    let mut last_run_at = history.last_maintenance_at().ok().flatten();
    loop {
        let mut state = shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if state.stopped {
                return;
            }
            if !state.enabled {
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let now_ms = current_time_millis();
            let due = state.run_now || automatic_clean_due(true, last_run_at, now_ms);
            let retry_wait = state
                .retry_after
                .map(|retry_after| retry_after.saturating_duration_since(Instant::now()));
            if due && retry_wait.is_none_or(|retry_after| retry_after.is_zero()) {
                state.run_now = false;
                state.retry_after = None;
                break;
            }
            let wait = retry_wait.unwrap_or_else(|| time_until_next_run(last_run_at, now_ms));
            let (new_state, _) = shared
                .wake
                .wait_timeout(state, wait.max(Duration::from_millis(1)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = new_state;
        }
        drop(state);

        match history.clean(false) {
            Ok(report) => last_run_at = Some(report.completed_at),
            Err(error) => {
                eprintln!("clipboardd: scheduled maintenance failed: {error}");
                let mut state = shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.retry_after = Some(Instant::now() + RETRY_DELAY);
            }
        }
    }
}

fn time_until_next_run(last_run_at: Option<i64>, now_ms: i64) -> Duration {
    let due_at = last_run_at
        .map(|last_run| last_run.saturating_add(MAINTENANCE_INTERVAL_MS))
        .unwrap_or(now_ms);
    Duration::from_millis(due_at.saturating_sub(now_ms).max(1) as u64)
}

fn current_time_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
