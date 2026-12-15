use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use linux_clipboard_manager::clipboard::transfer::CaptureEvent;
use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::{AppSettings, SettingsStore};
use linux_clipboard_manager::daemon::DaemonService;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::client::request as ipc_request;
use linux_clipboard_manager::ipc::protocol::{
    ErrorCode, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use mio::{Poll, Token};
use tempfile::{TempDir, tempdir};

struct SettingsHarness {
    runtime_root: TempDir,
    config_home: TempDir,
    data_home: TempDir,
    socket_path: PathBuf,
    history: HistoryClient,
    clipboard_commands: Receiver<ClipboardCommand>,
    _poll: Poll,
    server: Option<JoinHandle<Result<(), ServerError>>>,
    worker: Option<JoinHandle<()>>,
}

impl SettingsHarness {
    fn start(seed_text: Option<&str>) -> Self {
        let runtime_root = private_tempdir();
        let config_home = private_tempdir();
        let data_home = private_tempdir();
        let runtime_directory = ensure_runtime_directory(runtime_root.path()).unwrap();
        let config_directory =
            ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
        let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
        let mut store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
        if let Some(text) = seed_text {
            store.save_text(text, 100).unwrap();
        }
        let (history, worker) = HistoryClient::spawn(store, 32).unwrap();
        let settings_store = SettingsStore::open(&config_directory).unwrap();
        let settings = settings_store.load_or_default().unwrap();
        let poll = Poll::new().unwrap();
        let waker = X11EventWaker::new(poll.registry(), Token(49)).unwrap();
        let (sender, clipboard_commands) = sync_channel(16);
        let clipboard = ClipboardControl::new(sender, waker);
        let service = DaemonService::new_with_settings(
            history.clone(),
            clipboard,
            settings_store,
            settings,
            Instant::now(),
        );
        let socket_path = runtime_directory.join("daemon.sock");
        let listener = bind_daemon_socket(&socket_path).unwrap();
        let server_path = socket_path.clone();
        let server = thread::spawn(move || {
            let mut service = service;
            serve_with_handler(listener, &server_path, |request| {
                service.handle_request(request)
            })
        });
        Self {
            runtime_root,
            config_home,
            data_home,
            socket_path,
            history,
            clipboard_commands,
            _poll: poll,
            server: Some(server),
            worker: Some(worker),
        }
    }

    fn request(&self, message: Request) -> Response {
        ipc_request(
            &self.socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: message,
            },
        )
        .unwrap()
        .response
    }

    fn shutdown(&mut self) {
        let _ = self.request(Request::Shutdown);
        if let Some(server) = self.server.take() {
            server.join().unwrap().unwrap();
        }
        self.history.shutdown().unwrap();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

impl Drop for SettingsHarness {
    fn drop(&mut self) {
        if self.server.is_some() {
            self.shutdown();
        }
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn config_store(harness: &SettingsHarness) -> SettingsStore {
    SettingsStore::open(&harness.config_home.path().join("clipboard")).unwrap()
}

fn capture(text: &str, observed_at: i64, generation: u64) -> CaptureEvent {
    CaptureEvent {
        owner: 321,
        observed_at,
        generation,
        text: text.to_owned(),
    }
}

#[test]
fn settings_get_returns_defaults() {
    let mut harness = SettingsHarness::start(None);

    let response = harness.request(Request::GetSettings);

    assert_eq!(response, Response::Settings(AppSettings::default()));
    harness.shutdown();
}

#[test]
fn valid_update_persists_across_restart() {
    let mut harness = SettingsHarness::start(None);
    let settings = AppSettings {
        global_shortcut: "Super+Alt+V".to_owned(),
        max_history_entries: 123,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings {
            settings: settings.clone()
        }),
        Response::Settings(settings.clone())
    );
    harness.shutdown();

    assert_eq!(config_store(&harness).load_or_default().unwrap(), settings);
}

#[test]
fn invalid_update_keeps_previous_file() {
    let mut harness = SettingsHarness::start(None);
    let invalid = AppSettings {
        max_history_entries: 0,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings { settings: invalid }),
        Response::Error(ErrorCode::InvalidRequest)
    );
    assert_eq!(
        config_store(&harness).load_or_default().unwrap(),
        AppSettings::default()
    );
    harness.shutdown();
}

#[test]
fn lowered_limits_apply_without_restart() {
    let mut harness = SettingsHarness::start(None);
    let settings = AppSettings {
        max_history_entries: 1,
        ..AppSettings::default()
    };
    assert!(matches!(
        harness.request(Request::UpdateSettings { settings }),
        Response::Settings(_)
    ));
    harness
        .history
        .try_capture(capture("old entry", 1, 1))
        .unwrap();
    harness
        .history
        .try_capture(capture("new entry", 2, 2))
        .unwrap();
    let entries = harness.history.page(0, 10).unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].preview, "new entry");
    harness.shutdown();
}

#[test]
fn pinned_conflict_preserves_old_limits() {
    let mut harness = SettingsHarness::start(None);
    harness
        .history
        .try_capture(capture("first pinned", 1, 1))
        .unwrap();
    harness
        .history
        .try_capture(capture("second pinned", 2, 2))
        .unwrap();
    let entries = harness.history.page(0, 10).unwrap();
    for entry in entries {
        harness.history.set_pinned(entry.id, true).unwrap();
    }
    let update = AppSettings {
        max_history_entries: 1,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings { settings: update }),
        Response::Error(ErrorCode::CapacityBlocked)
    );
    assert_eq!(
        config_store(&harness).load_or_default().unwrap(),
        AppSettings::default()
    );
    assert_eq!(harness.history.page(0, 10).unwrap().len(), 2);
    harness.shutdown();
}

#[test]
fn secure_backup_enablement_requires_setup() {
    let mut harness = SettingsHarness::start(None);
    let settings = AppSettings {
        automatic_backup: true,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings { settings }),
        Response::Error(ErrorCode::SecureSetupRequired)
    );
    assert_eq!(
        config_store(&harness).load_or_default().unwrap(),
        AppSettings::default()
    );
    harness.shutdown();
}

#[test]
fn unsupported_sensitive_hint_setting_is_rejected() {
    let mut harness = SettingsHarness::start(None);
    let settings = AppSettings {
        respect_sensitive_hints: false,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings { settings }),
        Response::Error(ErrorCode::UnsupportedFeature)
    );
    assert_eq!(
        config_store(&harness).load_or_default().unwrap(),
        AppSettings::default()
    );
    harness.shutdown();
}

#[test]
fn recording_update_routes_to_clipboard_backend_and_status() {
    let mut harness = SettingsHarness::start(None);
    let paused_settings = AppSettings {
        recording_enabled: false,
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings {
            settings: paused_settings
        }),
        Response::Settings(AppSettings {
            recording_enabled: false,
            ..AppSettings::default()
        })
    );
    assert!(matches!(
        harness.clipboard_commands.recv().unwrap(),
        ClipboardCommand::Pause
    ));
    assert!(matches!(
        harness.request(Request::Status),
        Response::Status(status) if status.capture == linux_clipboard_manager::ipc::protocol::CaptureState::Paused
    ));

    let resumed_settings = AppSettings::default();
    assert_eq!(
        harness.request(Request::UpdateSettings {
            settings: resumed_settings.clone()
        }),
        Response::Settings(resumed_settings)
    );
    assert!(matches!(
        harness.clipboard_commands.recv().unwrap(),
        ClipboardCommand::Resume
    ));
    assert!(matches!(
        harness.request(Request::Status),
        Response::Status(status) if status.capture == linux_clipboard_manager::ipc::protocol::CaptureState::Recording
    ));
    harness.shutdown();
}

#[test]
fn application_exclusion_updates_clipboard_backend() {
    let mut harness = SettingsHarness::start(None);
    let settings = AppSettings {
        excluded_applications: vec!["ExampleEditor".to_owned()],
        ..AppSettings::default()
    };

    assert_eq!(
        harness.request(Request::UpdateSettings {
            settings: settings.clone()
        }),
        Response::Settings(settings)
    );
    assert!(matches!(
        harness.clipboard_commands.recv().unwrap(),
        ClipboardCommand::SetExcludedApplications(exclusions)
            if exclusions == vec!["ExampleEditor"]
    ));
    harness.shutdown();
}

#[test]
fn config_cli_prints_no_clipboard_text() {
    const SENTINEL: &str = "synthetic-private-clipboard-sentinel";
    let mut harness = SettingsHarness::start(Some(SENTINEL));
    let output = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["config", "show"])
        .env("XDG_RUNTIME_DIR", harness.runtime_root.path())
        .env("XDG_CONFIG_HOME", harness.config_home.path())
        .env("XDG_DATA_HOME", harness.data_home.path())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains(SENTINEL));
    harness.shutdown();
}

#[test]
fn config_cli_sets_persisted_shortcut_preference() {
    let mut harness = SettingsHarness::start(None);
    let output = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["config", "set", "global_shortcut", "Super+Alt+V"])
        .env("XDG_RUNTIME_DIR", harness.runtime_root.path())
        .env("XDG_CONFIG_HOME", harness.config_home.path())
        .env("XDG_DATA_HOME", harness.data_home.path())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(
        config_store(&harness)
            .load_or_default()
            .unwrap()
            .global_shortcut,
        "Super+Alt+V"
    );
    harness.shutdown();
}
