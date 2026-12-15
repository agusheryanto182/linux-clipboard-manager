use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::sync_channel;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::{AppSettings, SettingsStore};
use linux_clipboard_manager::daemon::DaemonService;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use linux_clipboard_manager::maintenance::scheduler::MaintenanceScheduler;
use mio::{Poll, Token};
use tempfile::{TempDir, tempdir};

struct RunningService {
    _runtime_root: TempDir,
    _config_home: TempDir,
    _data_home: TempDir,
    socket_path: PathBuf,
    history: HistoryClient,
    scheduler: MaintenanceScheduler,
    worker: Option<JoinHandle<()>>,
    server: Option<JoinHandle<Result<(), ServerError>>>,
    _commands: std::sync::mpsc::Receiver<ClipboardCommand>,
    _poll: Poll,
}

impl RunningService {
    fn request(&self, message: Request) -> Response {
        request(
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
        self.scheduler.shutdown();
        self.history.shutdown().unwrap();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

impl Drop for RunningService {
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

fn start_service() -> (
    RunningService,
    linux_clipboard_manager::maintenance::scheduler::MaintenanceControl,
) {
    let runtime_root = private_tempdir();
    let config_home = private_tempdir();
    let data_home = private_tempdir();
    let runtime_directory = ensure_runtime_directory(runtime_root.path()).unwrap();
    let config_directory = ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
    let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let settings_store = SettingsStore::open(&config_directory).unwrap();
    let settings = AppSettings {
        automatic_cleaning: false,
        ..settings_store.load_or_default().unwrap()
    };
    settings_store.save_atomic(&settings).unwrap();
    let store = HistoryStore::open_with_limits(
        &data_directory.join("history.db"),
        settings.history_limits(),
    )
    .unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let scheduler = MaintenanceScheduler::spawn(history.clone(), false).unwrap();
    let control = scheduler.control();
    let poll = Poll::new().unwrap();
    let waker = X11EventWaker::new(poll.registry(), Token(82)).unwrap();
    let (sender, commands) = sync_channel(16);
    let clipboard = ClipboardControl::new(sender, waker);
    let service = DaemonService::new_with_scheduler(
        history.clone(),
        clipboard,
        settings_store,
        settings,
        Instant::now(),
        control.clone(),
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
    (
        RunningService {
            _runtime_root: runtime_root,
            _config_home: config_home,
            _data_home: data_home,
            socket_path,
            history,
            scheduler,
            worker: Some(worker),
            server: Some(server),
            _commands: commands,
            _poll: poll,
        },
        control,
    )
}

#[test]
fn automatic_cleaning_setting_updates_scheduler_without_restart() {
    let (mut service, control) = start_service();
    assert!(!control.is_enabled());

    let enabled = AppSettings {
        automatic_cleaning: true,
        ..AppSettings::default()
    };
    assert_eq!(
        service.request(Request::UpdateSettings { settings: enabled }),
        Response::Settings(AppSettings {
            automatic_cleaning: true,
            ..AppSettings::default()
        })
    );
    assert!(control.is_enabled());

    let disabled = AppSettings {
        automatic_cleaning: false,
        ..AppSettings::default()
    };
    assert_eq!(
        service.request(Request::UpdateSettings {
            settings: disabled.clone()
        }),
        Response::Settings(disabled)
    );
    assert!(!control.is_enabled());
    service.shutdown();
}
