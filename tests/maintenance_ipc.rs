use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::sync_channel;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use linux_clipboard_manager::clipboard::transfer::CaptureEvent;
use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use linux_clipboard_manager::config::paths::ensure_data_directory;
use linux_clipboard_manager::daemon::DaemonService;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use mio::{Poll, Token};
use tempfile::{TempDir, tempdir};

struct MaintenanceHarness {
    runtime_root: TempDir,
    data_home: TempDir,
    socket_path: PathBuf,
    history: HistoryClient,
    _clipboard_commands: std::sync::mpsc::Receiver<ClipboardCommand>,
    _poll: Poll,
    server: Option<JoinHandle<Result<(), ServerError>>>,
    worker: Option<JoinHandle<()>>,
}

impl MaintenanceHarness {
    fn start() -> Self {
        let runtime_root = private_tempdir();
        let data_home = private_tempdir();
        let runtime_directory = ensure_runtime_directory(runtime_root.path()).unwrap();
        let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
        let store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
        let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
        let poll = Poll::new().unwrap();
        let waker = X11EventWaker::new(poll.registry(), Token(63)).unwrap();
        let (sender, clipboard_commands) = sync_channel(16);
        let clipboard = ClipboardControl::new(sender, waker);
        let service = DaemonService::new(history.clone(), clipboard, Instant::now());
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
            data_home,
            socket_path,
            history,
            _clipboard_commands: clipboard_commands,
            _poll: poll,
            server: Some(server),
            worker: Some(worker),
        }
    }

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
        self.history.shutdown().unwrap();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

impl Drop for MaintenanceHarness {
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

fn capture(text: &str, observed_at: i64) -> CaptureEvent {
    CaptureEvent {
        owner: 123,
        observed_at,
        generation: 1,
        text: text.to_owned(),
    }
}

#[test]
fn clean_dry_run_and_storage_are_available_over_ipc() {
    let mut harness = MaintenanceHarness::start();
    harness
        .history
        .try_capture(capture("synthetic expired clipboard item", 0))
        .unwrap();
    let _ = harness.history.page(0, 10).unwrap();

    assert!(matches!(
        harness.request(Request::Clean { dry_run: true }),
        Response::Maintenance(report) if report.dry_run && report.expired_removed == 1
    ));
    assert!(matches!(
        harness.request(Request::Storage),
        Response::Storage(usage) if usage.entry_count == 1 && usage.logical_text_bytes == "synthetic expired clipboard item".len() as u64
    ));
    assert!(matches!(
        harness.request(Request::Clean { dry_run: false }),
        Response::Maintenance(report) if !report.dry_run && report.expired_removed == 1
    ));
    assert!(matches!(
        harness.request(Request::Page { offset: 0, limit: 10 }),
        Response::Entries(entries) if entries.is_empty()
    ));
    harness.shutdown();
}

#[test]
fn maintenance_cli_reports_usage_without_content() {
    const SENTINEL: &str = "synthetic maintenance clipboard sentinel";
    let mut harness = MaintenanceHarness::start();
    harness.history.try_capture(capture(SENTINEL, 0)).unwrap();
    let _ = harness.history.page(0, 10).unwrap();

    let clean = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["clean", "--dry-run"])
        .env("XDG_RUNTIME_DIR", harness.runtime_root.path())
        .env("XDG_DATA_HOME", harness.data_home.path())
        .output()
        .unwrap();
    assert!(clean.status.success());
    assert!(String::from_utf8_lossy(&clean.stdout).contains("would remove"));
    assert!(!String::from_utf8_lossy(&clean.stdout).contains(SENTINEL));

    let storage = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["storage"])
        .env("XDG_RUNTIME_DIR", harness.runtime_root.path())
        .env("XDG_DATA_HOME", harness.data_home.path())
        .output()
        .unwrap();
    assert!(storage.status.success());
    assert!(String::from_utf8_lossy(&storage.stdout).contains("logical text bytes"));
    assert!(!String::from_utf8_lossy(&storage.stdout).contains(SENTINEL));
    harness.shutdown();
}
