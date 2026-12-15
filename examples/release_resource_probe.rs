use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use age::secrecy::{ExposeSecret, SecretString};
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::{AppSettings, SettingsStore};
use linux_clipboard_manager::history::HistoryStore;
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    IpcSecret, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::ensure_runtime_directory;
use serde::Serialize;
use tempfile::{TempDir, tempdir};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask};

const TEST_SELECTION: &str = "_JUNIE_TEST_PERF_CLIPBOARD";
const CLIPBOARD_SELECTION_NAME: &str = "CLIPBOARD";
const SYNTHETIC_ENTRY_COUNT: usize = 10_000;
const EXPIRED_ENTRY_COUNT: usize = 100;
const WINDOW_TITLE: &str = "Clipboard History";

#[derive(Clone, Copy, Debug, Default)]
struct MemorySample {
    rss_kib: u64,
    pss_kib: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProcessSample {
    memory: MemorySample,
    cpu_ns: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
struct ActionMeasurement {
    elapsed_ms: u64,
    cpu_ms: u64,
    peak_rss_kib: u64,
    peak_pss_kib: u64,
}

#[derive(Debug, Serialize)]
struct PerformanceReport {
    synthetic_entries: usize,
    daemon_idle_rss_kib: u64,
    daemon_idle_pss_kib: u64,
    daemon_idle_cpu_percent: f64,
    cold_popup_map_ms: u64,
    cold_popup_rss_kib: u64,
    cold_popup_pss_kib: u64,
    warm_popup_map_ms: u64,
    warm_popup_rss_kib: u64,
    warm_popup_pss_kib: u64,
    search_matches: u64,
    search: ActionMeasurement,
    cleaning: ActionMeasurement,
    backup: ActionMeasurement,
}

struct DaemonChild {
    child: Child,
    socket_path: PathBuf,
}

impl DaemonChild {
    fn start(
        binary: &Path,
        runtime_root: &Path,
        config_home: &Path,
        data_home: &Path,
    ) -> Result<Self, Box<dyn Error>> {
        let runtime_directory = ensure_runtime_directory(runtime_root)?;
        let child = Command::new(binary)
            .args(["--test-selection", TEST_SELECTION])
            .env("XDG_RUNTIME_DIR", runtime_root)
            .env("XDG_CONFIG_HOME", config_home)
            .env("XDG_DATA_HOME", data_home)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        Ok(Self {
            child,
            socket_path: runtime_directory.join("daemon.sock"),
        })
    }

    fn wait_until_ready(&mut self) -> Result<(), Box<dyn Error>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.child.try_wait()?.is_some() {
                return Err(std::io::Error::other("probe daemon exited during startup").into());
            }
            if matches!(self.request(Request::Status), Ok(Response::Status(_))) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err(std::io::Error::other("probe daemon did not become ready").into())
    }

    fn request(&self, message: Request) -> Result<Response, Box<dyn Error>> {
        let response = request(
            &self.socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: message,
            },
        )?;
        Ok(response.response)
    }

    fn stop(&mut self) -> Result<(), Box<dyn Error>> {
        if self.child.try_wait()?.is_none() {
            let _ = self.request(Request::Shutdown)?;
            wait_for_child(&mut self.child, Duration::from_secs(5))?;
        }
        Ok(())
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::var_os("DISPLAY").is_none() {
        return Err(std::io::Error::other("release GTK probe requires an X11 DISPLAY").into());
    }
    if TEST_SELECTION == CLIPBOARD_SELECTION_NAME {
        return Err(std::io::Error::other("performance probe must not use CLIPBOARD").into());
    }
    let runtime_root = private_tempdir()?;
    let config_home = private_tempdir()?;
    let data_home = private_tempdir()?;
    let config_directory = ensure_config_directory(&config_home.path().join("clipboard"))?;
    let data_directory = ensure_data_directory(&data_home.path().join("clipboard"))?;
    let settings = AppSettings {
        automatic_cleaning: false,
        automatic_backup: false,
        ..AppSettings::default()
    };
    let settings_store = SettingsStore::open(&config_directory)?;
    settings_store.save_atomic(&settings)?;
    seed_synthetic_history(
        &data_directory.join("history.db"),
        settings.history_limits(),
    )?;

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_directory = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("target"));
    let target_directory = if target_directory.is_absolute() {
        target_directory
    } else {
        manifest.join(target_directory)
    };
    let daemon_binary = target_directory.join("release/clipboardd");
    let clipboard_binary = target_directory.join("release/clipboard");
    if !daemon_binary.is_file() || !clipboard_binary.is_file() {
        return Err(std::io::Error::other("run `cargo build --release` before this probe").into());
    }

    let mut daemon = DaemonChild::start(
        &daemon_binary,
        runtime_root.path(),
        config_home.path(),
        data_home.path(),
    )?;
    daemon.wait_until_ready()?;
    thread::sleep(Duration::from_millis(250));
    let before_idle = sample_process(daemon.child.id())?;
    thread::sleep(Duration::from_secs(1));
    let after_idle = sample_process(daemon.child.id())?;
    let idle_cpu_percent =
        after_idle.cpu_ns.saturating_sub(before_idle.cpu_ns) as f64 / 1_000_000_000.0 * 100.0;

    let search_matches = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let search_count = std::sync::Arc::clone(&search_matches);
    let socket_path = daemon.socket_path.clone();
    let search = measure_action(daemon.child.id(), move || {
        let response = request(
            &socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: Request::Search {
                    query: "performance-needle-target".to_owned(),
                    offset: 0,
                    limit: 20,
                },
            },
        )
        .map_err(|error| error.to_string())?;
        let Response::Entries(entries) = response.response else {
            return Err("unexpected synthetic search response".to_owned());
        };
        search_count.store(entries.len() as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    })?;

    let socket_path = daemon.socket_path.clone();
    let cleaning = measure_action(daemon.child.id(), move || {
        let response = request(
            &socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: Request::Clean { dry_run: false },
            },
        )
        .map_err(|error| error.to_string())?;
        if !matches!(response.response, Response::Maintenance(_)) {
            return Err("unexpected clean response".to_owned());
        }
        Ok(())
    })?;

    let passphrase = SecretString::from("synthetic performance backup passphrase".to_owned());
    let socket_path = daemon.socket_path.clone();
    let backup = measure_action(daemon.child.id(), move || {
        let response = request(
            &socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: Request::CreateBackup {
                    passphrase: Some(IpcSecret::new(passphrase.expose_secret().to_owned())),
                },
            },
        )
        .map_err(|error| error.to_string())?;
        let Response::BackupStarted { job_id } = response.response else {
            return Err("unexpected backup start response".to_owned());
        };
        loop {
            let response = request(
                &socket_path,
                RequestEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    request: Request::BackupStatus { job_id },
                },
            )
            .map_err(|error| error.to_string())?;
            match response.response {
                Response::BackupStatus {
                    status: linux_clipboard_manager::backup::BackupJobStatus::Running,
                    ..
                } => thread::sleep(Duration::from_millis(50)),
                Response::BackupStatus {
                    status: linux_clipboard_manager::backup::BackupJobStatus::BackupCreated(_),
                    ..
                } => return Ok(()),
                _ => return Err("synthetic backup failed".to_owned()),
            }
        }
    })?;

    let mut monitor = WindowMonitor::connect()?;
    let (cold_popup_map_ms, cold_popup_memory, mut cold_popup_child) = measure_popup(
        &mut monitor,
        &clipboard_binary,
        runtime_root.path(),
        config_home.path(),
        data_home.path(),
    )?;
    close_popup(
        &clipboard_binary,
        &runtime_root,
        &config_home,
        &data_home,
        &mut cold_popup_child,
    )?;
    let (warm_popup_map_ms, warm_popup_memory, mut warm_popup_child) = measure_popup(
        &mut monitor,
        &clipboard_binary,
        runtime_root.path(),
        config_home.path(),
        data_home.path(),
    )?;
    close_popup(
        &clipboard_binary,
        &runtime_root,
        &config_home,
        &data_home,
        &mut warm_popup_child,
    )?;

    let report = PerformanceReport {
        synthetic_entries: SYNTHETIC_ENTRY_COUNT,
        daemon_idle_rss_kib: after_idle.memory.rss_kib,
        daemon_idle_pss_kib: after_idle.memory.pss_kib,
        daemon_idle_cpu_percent: idle_cpu_percent,
        cold_popup_map_ms,
        cold_popup_rss_kib: cold_popup_memory.rss_kib,
        cold_popup_pss_kib: cold_popup_memory.pss_kib,
        warm_popup_map_ms,
        warm_popup_rss_kib: warm_popup_memory.rss_kib,
        warm_popup_pss_kib: warm_popup_memory.pss_kib,
        search_matches: search_matches.load(std::sync::atomic::Ordering::Relaxed),
        search,
        cleaning,
        backup,
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    daemon.stop()?;
    Ok(())
}

fn seed_synthetic_history(
    path: &Path,
    limits: linux_clipboard_manager::maintenance::limits::Limits,
) -> Result<(), Box<dyn Error>> {
    let mut store = HistoryStore::open_with_limits(path, limits)?;
    let now = current_time_ms();
    for index in 0..SYNTHETIC_ENTRY_COUNT {
        let copied_at = if index < EXPIRED_ENTRY_COUNT {
            now - 40 * 24 * 60 * 60 * 1000
        } else {
            now - (SYNTHETIC_ENTRY_COUNT - index) as i64 * 1000
        };
        let marker = if index == SYNTHETIC_ENTRY_COUNT - 1 {
            "performance-needle-target"
        } else {
            "performance-control"
        };
        let text = format!("synthetic search {marker} entry {index:05} café 雪");
        store.save_text(&text, copied_at)?;
    }
    Ok(())
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn private_tempdir() -> Result<TempDir, Box<dyn Error>> {
    let directory = tempdir()?;
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
    Ok(directory)
}

fn measure_action<F>(pid: u32, action: F) -> Result<ActionMeasurement, Box<dyn Error>>
where
    F: FnOnce() -> Result<(), String> + Send + 'static,
{
    let started = Instant::now();
    let initial = sample_process(pid)?;
    let (sender, receiver) = mpsc::sync_channel(1);
    let action_thread = thread::spawn(move || {
        let _ = sender.send(action());
    });
    let mut peak_memory = initial.memory;
    let result = loop {
        if let Ok(sample) = sample_process(pid) {
            peak_memory.rss_kib = peak_memory.rss_kib.max(sample.memory.rss_kib);
            peak_memory.pss_kib = peak_memory.pss_kib.max(sample.memory.pss_kib);
        }
        match receiver.try_recv() {
            Ok(result) => break result,
            Err(TryRecvError::Disconnected) => {
                return Err(
                    std::io::Error::other("measurement action stopped unexpectedly").into(),
                );
            }
            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
        }
    };
    action_thread
        .join()
        .map_err(|_| std::io::Error::other("measurement action panicked"))?;
    result.map_err(std::io::Error::other)?;
    let final_sample = sample_process(pid)?;
    peak_memory.rss_kib = peak_memory.rss_kib.max(final_sample.memory.rss_kib);
    peak_memory.pss_kib = peak_memory.pss_kib.max(final_sample.memory.pss_kib);
    Ok(ActionMeasurement {
        elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        cpu_ms: final_sample
            .cpu_ns
            .saturating_sub(initial.cpu_ns)
            .saturating_div(1_000_000),
        peak_rss_kib: peak_memory.rss_kib,
        peak_pss_kib: peak_memory.pss_kib,
    })
}

fn sample_process(pid: u32) -> Result<ProcessSample, Box<dyn Error>> {
    let memory = parse_smaps_rollup(&fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))?)
        .ok_or_else(|| std::io::Error::other("smaps_rollup lacks RSS/PSS"))?;
    let task_directory = PathBuf::from(format!("/proc/{pid}/task"));
    let mut cpu_ns = 0u64;
    for task in fs::read_dir(task_directory)? {
        let task = task?;
        let schedstat = fs::read_to_string(task.path().join("schedstat"))?;
        cpu_ns = cpu_ns.saturating_add(
            parse_schedstat_cpu_ns(&schedstat)
                .ok_or_else(|| std::io::Error::other("schedstat contains no CPU time"))?,
        );
    }
    Ok(ProcessSample { memory, cpu_ns })
}

fn parse_smaps_rollup(contents: &str) -> Option<MemorySample> {
    let mut sample = MemorySample::default();
    let mut found_rss = false;
    let mut found_pss = false;
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        match fields.next()? {
            "Rss:" => {
                sample.rss_kib = fields.next()?.parse().ok()?;
                found_rss = true;
            }
            "Pss:" => {
                sample.pss_kib = fields.next()?.parse().ok()?;
                found_pss = true;
            }
            _ => {}
        }
    }
    (found_rss && found_pss).then_some(sample)
}

fn parse_schedstat_cpu_ns(contents: &str) -> Option<u64> {
    contents.split_whitespace().next()?.parse().ok()
}

struct WindowMonitor {
    connection: x11rb::rust_connection::RustConnection,
    window_name: u32,
    utf8_string: u32,
}

impl WindowMonitor {
    fn connect() -> Result<Self, Box<dyn Error>> {
        let (connection, screen_number) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen_number].root;
        connection
            .change_window_attributes(
                root,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY),
            )?
            .check()?;
        let window_name = connection
            .intern_atom(false, b"_NET_WM_NAME")?
            .reply()?
            .atom;
        let utf8_string = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
        connection.flush()?;
        Ok(Self {
            connection,
            window_name,
            utf8_string,
        })
    }

    fn wait_for_popup(&self, started: Instant) -> Result<u64, Box<dyn Error>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(Event::MapNotify(event)) = self.connection.poll_for_event()? {
                let title = self
                    .connection
                    .get_property(
                        false,
                        event.window,
                        self.window_name,
                        self.utf8_string,
                        0,
                        1024,
                    )?
                    .reply();
                if let Ok(title) = title
                    && String::from_utf8_lossy(&title.value) == WINDOW_TITLE
                {
                    return Ok(started.elapsed().as_millis().min(u64::MAX as u128) as u64);
                }
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        Err(std::io::Error::other("popup did not map within ten seconds").into())
    }
}

fn measure_popup(
    monitor: &mut WindowMonitor,
    clipboard_binary: &Path,
    runtime_root: &Path,
    config_home: &Path,
    data_home: &Path,
) -> Result<(u64, MemorySample, Child), Box<dyn Error>> {
    let started = Instant::now();
    let child = Command::new(clipboard_binary)
        .arg("toggle")
        .env("XDG_RUNTIME_DIR", runtime_root)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_DATA_HOME", data_home)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mapped_ms = monitor.wait_for_popup(started)?;
    thread::sleep(Duration::from_millis(300));
    let memory = sample_process(child.id())?.memory;
    Ok((mapped_ms, memory, child))
}

fn close_popup(
    clipboard_binary: &Path,
    runtime_root: &TempDir,
    config_home: &TempDir,
    data_home: &TempDir,
    gui_child: &mut Child,
) -> Result<(), Box<dyn Error>> {
    let mut toggle = Command::new(clipboard_binary)
        .arg("toggle")
        .env("XDG_RUNTIME_DIR", runtime_root.path())
        .env("XDG_CONFIG_HOME", config_home.path())
        .env("XDG_DATA_HOME", data_home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    wait_for_child(&mut toggle, Duration::from_secs(5))?;
    wait_for_child(gui_child, Duration::from_secs(5))?;
    Ok(())
}

fn wait_for_child(child: &mut Child, timeout: Duration) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(std::io::Error::other("child did not exit before timeout").into())
}

#[cfg(test)]
mod tests {
    use super::{
        ActionMeasurement, PerformanceReport, TEST_SELECTION, parse_schedstat_cpu_ns,
        parse_smaps_rollup,
    };

    #[test]
    fn parses_smaps_rollup_rss_and_pss() {
        let sample = "Rss:                 1024 kB\nPss:                  768 kB\n";

        assert_eq!(parse_smaps_rollup(sample).unwrap().rss_kib, 1024);
        assert_eq!(parse_smaps_rollup(sample).unwrap().pss_kib, 768);
    }

    #[test]
    fn parses_process_cpu_nanoseconds_from_schedstat() {
        assert_eq!(parse_schedstat_cpu_ns("1234567 900 14\n"), Some(1_234_567));
        assert_eq!(parse_schedstat_cpu_ns(""), None);
    }

    #[test]
    fn probe_uses_a_private_selection_name() {
        assert!(TEST_SELECTION.starts_with("_JUNIE_TEST_"));
        assert_ne!(TEST_SELECTION, "CLIPBOARD");
        assert_ne!(TEST_SELECTION, "PRIMARY");
    }

    #[test]
    fn performance_report_never_serializes_clipboard_content() {
        let report = PerformanceReport {
            synthetic_entries: 10_000,
            daemon_idle_rss_kib: 1,
            daemon_idle_pss_kib: 1,
            daemon_idle_cpu_percent: 0.0,
            cold_popup_map_ms: 1,
            cold_popup_rss_kib: 1,
            cold_popup_pss_kib: 1,
            warm_popup_map_ms: 1,
            warm_popup_rss_kib: 1,
            warm_popup_pss_kib: 1,
            search_matches: 1,
            search: ActionMeasurement::default(),
            cleaning: ActionMeasurement::default(),
            backup: ActionMeasurement::default(),
        };
        let output = serde_json::to_string(&report).unwrap();

        assert!(!output.contains("synthetic private clipboard text"));
    }
}
